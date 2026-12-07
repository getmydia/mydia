# Playback: who decides what plays

The server answers "what can this device play" through `streamingCandidates`.
Everything after that is the player's, in `lib/core/playback/`:

| Unit | Job |
| --- | --- |
| `planPlayback` (`playback_planner.dart`) | candidates plus memory in, `PlaybackPlan` out. A top-level function, not a class. Pure. |
| `fallbackPlan` (`playback_planner.dart`) | the transcode a fallback lands on: quality choice, source height and a throughput reading in, an `HlsPlan` out (adaptive under Auto, source resolution under Original). Also a function. Pure. |
| `PlaybackMemory` | per server: file shapes that failed to decode here (14 days), and the latest bandwidth stall on each link path (1 hour). An abstract class; `HivePlaybackMemory` backs the app, `InMemoryPlaybackMemory` backs tests. |
| `PlaybackMonitor` | one `HealthSample` a second from media_kit's streams and the engine's frame counters (mpv's properties on native, the video element's on web) |
| `AdaptationPolicy` | the sample window in, `FallbackToTranscode` out. Pure state machine. |
| `PlaybackController` | starts and ends sessions, and replaces a source on the live `Player` |

`PlayerScreen` builds the inputs, calls the controller, and renders what it
reports. It does not read the candidate list itself.

## The decision, and where to look when it is wrong

The initial decision, made once when a file starts, logs one line:
`[PlayerScreen] Plan: <plan> shape=<codec>/<bucket> bitrateKbps=<n>
path=<path> stallCeilingKbps=<n>`, where `<plan>` is `directPlay (<reason>)`
for a direct play, or `<strategy> <rung> (<reason>)` for an HLS plan (copy or
transcode carry a rung; direct play does not). The reason names the rule that
fired. `<path>` is the link path (`direct`, `relay`, `mixed`, `http`, or
`unknown` while a p2p connection has no peer path), and `stallCeilingKbps` is
the ceiling of the recent stall on it, `null` when there is none. Read that
line before reading code. A later switch, from verification or a quality
change, logs a different line; see "Verification" and "The switch".

The viewer's choice is Auto (the default), Original, or a fixed rung. Auto
direct plays or copies when the rules below allow it, and otherwise
transcodes at the source resolution, like Original, unless a recent stall on
the current link path says the file will not fit, in which case it asks for
the highest adaptive rung that does. Knowing nothing about the connection is
not evidence against it, so a play with no recent stall on its path tries
the file's own bytes, or transcodes uncapped when it cannot. A fallback after
a playback failure is a different case: under Auto it steps down deliberately
rather than waiting for evidence (`fallbackPlan`; see "Verification" below).
Original is the viewer's override: it bypasses remembered decode failures and
recent stalls, wherever that choice came from. A fixed rung pins its own caps
and always transcodes, skipping both checks below.

Three rules, in order, decide between direct play, copy and transcode for
Auto and Original alike. Direct play needs native, a leading DIRECT_PLAY or
REMUX, and no fixed rung chosen; for Auto it also needs a bitrate that fits,
with 30% headroom, the ceiling of any recent stall on the current link path.
Copy needs a non-leading HLS_COPY, the same bitrate condition for Auto, and
on web a MIME string `MediaSource.isTypeSupported` accepts. Otherwise
transcode.

A shape known to fail here (the failure memory below) also blocks direct play
and copy for Auto; picking Original in the quality menu tries it anyway,
whether that choice was just tapped, seeded from storage, or carried over
from the previous episode. A recent stall has the same carve-out: Original
plays the file's own bytes on any link, and buffers if the link cannot keep
up.

The stored `default_quality` key: `auto` reads back as Auto, `original` as
Original. Before the Auto rung existed, Original was the default and was
itself stored under the `auto` key, so an existing install's stored
preference now reads as Auto rather than Original.

A leading HLS_COPY is the server's `:needs_transcoding` verdict and is never
taken; see `lib/mydia/streaming/README.md`.

### Stalls, not a throughput estimate

The only bandwidth evidence Auto acts on is a stall that forced a fallback. A
bandwidth fallback records one `StallRecord` for the link path in use at that
moment: `direct`, `relay` or `mixed` over p2p, `http` otherwise, and nothing
while a p2p connection has no peer path. Its ceiling is the throughput read
while the source stalled, capped at 90% of the file's bitrate, or that cap
alone when the reading is missing or zero (`stallCeilingKbps`). A newer stall
on the same path replaces it, and it lapses after an hour, so a link that
recovers, or a relayed path that goes direct, gets a direct play attempt on
the next file. A weak link pays the verification window once an hour rather
than never being tried.

An earlier revision kept a running average of mpv's `cache-speed`, sampled
once a minute during clean playback, and gated direct play on it. That
reading measures consumption, not capacity: once mpv's demuxer cache is full
(media_kit's 32 MB default), mpv reads only as fast as playback drains it.
The average therefore converged on the bitrate of whatever Auto last played,
and with the 30% headroom it then refused direct play of files the link
carried without trouble, including the file it had just direct played. A
reading taken while a source stalls does not have this problem, since the
cache is draining then. Do not bring back an estimate built from
clean-playback samples.

## Verification

A direct play or copy source is watched for its first 20 seconds of playing
time. A fault before the first frame, more than one dropped frame a second
over 10 seconds, two stalls, or 15 seconds of a draining buffer under 10
seconds ahead replace it with a transcode at the same position, on the same
`Player`. Afterwards the drain check stays as is, but stalls and drops get
looser: three stalls in two minutes, or three consecutive 10-second windows
each over the drop limit. The numbers live in `AdaptationThresholds`.

The stall and drain rules act only when Auto is the choice
(`AdaptationPolicy.reactsToBandwidth`). Under Original only the fault and
dropped-frame rules can replace the source: the viewer asked for the file's
own bytes, and a slow link buffers rather than being swapped for a
transcode. Throughput is still measured either way. A quality pick that
delivers the same bytes reopens nothing and keeps the running policy, so the
pick flips that flag on it rather than starting a new one: media_kit's
streams do not replay, and a monitor created mid-playback would never see
playback as started.

A stall only counts once playback has run. media_kit reports buffering from
mpv's `start-file` until the file loads, and `play()` has been called by then,
so the open's own loading looks exactly like a stall; a 4K MKV with 38 MB of
embedded fonts spends seconds there. Nor does a stall that starts within 10
seconds of a track switch or seek: switching subtitle track makes mpv reopen
the byte range from the first cluster and pause for cache while it catches
up. The screen notes a track switch with the monitor just before asking
media_kit for it (`_setAudioTrack`, `_setSubtitleTrack`), as `seekToReal`
does for seeks, so the switch is on record before the rebuffer it causes;
`player.stream.track` still catches a switch the screen did not start.
Before both rules, opening such a file and picking its English subtitles was
two stalls, and a fallback for "your connection".

Fonts are the other reason a direct-play open is slow. Matroska stores
attachments before the first cluster and mpv reads them in full while
opening, although nothing here uses them (libass is off; see "Who draws
subtitles"). Measured 2026-09-23 on two web-dl anime episodes with 22 and 24
TTF attachments: the first cluster sat at 27 MB and 47 MB, and reading that
far over p2p at 100-200 Mbps was about 2 s of a 3.0-3.7 s time to first
frame. Rewriting the Attachments element into a same-length EBML Void, on
the server or in the local proxy, would let mpv skip it; that was considered
and not done.

This kind of switch logs its own line, not the `Plan:` line above:
`[PlayerScreen] Falling back to <plan>: <reason> at <n>s (<detail>)`.
`<plan>` is the fallback's own `describe()` (always ends
`(fallbackFromFailure)`, since `fallbackPlan` only ever builds that reason);
`<reason>` is the `FailureReason` that triggered it (`decodeFailed`,
`decodeTooSlow` or `bandwidth`); `<n>s` is the position it switched at;
`<detail>` names the rule and what it saw, such as
`bandwidth: 2 stalls at 3s, 9s; last interruption 9s`. Times inside
`<detail>` are monitor time since verification started, not positions.

A decode fallback always records the file's shape (RFC 6381 video codec plus
height bucket) against the server, regardless of the quality choice in play.
Whether that record is later consulted follows the same rule as "The
decision": a remembered shape skips direct play and copy for Auto on the next
play, and Original bypasses it regardless of where that choice came from. A
bandwidth fallback, which only Auto can trigger, records a stall for the
current link path (see "Stalls, not a throughput estimate"), and Auto
consults it on the next play over that path within the hour; Original
ignores it. There is no control to clear the box: a remembered shape expires
after 14 days and a stall after an hour, and Original skips both before
then.

### A source lost mid-playback

Verification judges the source, not the path to it. When the path itself
goes, the source is reopened as it was. The usual cause is iOS: a suspended
app has its listening sockets reclaimed, so after a resume the local media
proxy refuses every request while its `HttpServer` still looks bound. mpv
retries a refused connection on its own (`tcp: Connection to ... failed`),
then gives up with `Failed to open <url>.` and unloads the file.

Three pieces cover it:

- `LocalProxyService.healListener()` connects to its own port and, if
  nothing answers, binds again on the same port, or a new one if that is
  taken. `app.dart` calls it on every resume; a listener whose stream ends
  underneath the proxy triggers it too. A rebind on the same port needs
  nothing else, since mpv's own retry reaches it.
- `PlayerScreen` treats `Failed to open` after playback has advanced
  (`sourceLost`), or a heal that moved the port, as a lost source. It reopens
  the same plan through `_switchSource` at the last position reached while
  the file was playing, once per 30 seconds; a second loss inside that window
  shows the error page and its Retry. It logs
  `[PlayerScreen] Reopening after lost source at <n>s: <message>`.
- `ProgressService.resolveSync` reports nothing for position 0 with no
  player duration, which is mpv with no file loaded. The timeline would
  otherwise supply the duration and sync the dead player's 0 over the resume
  point.

## The switch

`PlaybackController.replaceSource` starts the new session, hands the source
to the screen's `_attachSource`, waits for the position stream to advance
(60 s bound), then ends the old session. Native opens the new media on the
live `Player`. Web disposes and recreates it: media_kit 1.2.6's web backend
stacks an hls.js instance per `open()` and never destroys the old one.
Every dispose is preceded and followed by `releaseHlsEngine`, which
destroys those instances (the second call catches an `open()` that was still
queued on media_kit's lock when the first ran): left alive, hls.js 1.7 answers the closed MediaSource by
re-attaching and calling `play()`, so a disposed player kept playing audio
off-screen.

Verification only arms once the switch has landed, that first advance, on
both platforms: a fault on the incoming source before then surfaces as an
error page rather than a fallback, and a fallback requested while a switch is
already in flight is silently dropped rather than queued.

Seeks past a WINDOW playlist (servers older than full-playlist support) and a
quality change that needs different bytes use the same switch. There is no
restart path.

A switch keeps the viewer's subtitle choice. Opening the new file drops any
subtitle mpv was given with `sub-add`, and media_kit resets its own record of
the selection, so `_switchSource` captures the choice before the old file goes
away and `_restoreSubtitleIntent` applies it again once the switch lands. A
sidecar comes back from the body already fetched. An embedded stream is
matched across Original and a transcode by its ffprobe stream index, which is
both the server's track id and mpv's `ff-index`, with the language tags as a
cross-check. An image track (PGS, VobSub, DVB, XSUB) comes back on native as a
bitmap sidecar: the server stream-copies it into `subs_<index>.mks` in the
session, and the player polls through the server's 503s, saves the file and
`sub-add`s the local copy (`image_subtitle_sidecar.dart`). On web, or against
a server too old to serve one, subtitles turn off with a toast saying so.
An explicit Off is applied
again; a viewer who never touched subtitles gets no call at all, so mpv keeps
the defaults it uses on a fresh open. Subtitle picks are ignored while a
switch is in flight, the same way quality picks are.


A subtitle call already on its way when a switch starts, such as the restore
from the switch before or a pick still fetching its body, waits for the switch
to finish and then drops itself if the switch superseded it. The switch in turn
waits for a subtitle call already running before it replaces the file, so
neither reaches a player that is being disposed (web) or is opening another
file (native). `SourceSwitchGate` holds both rules. A failed switch supersedes
nothing, so a pick it held back still lands on the source that stayed. Two
callers wanting the same subtitle body while it is still fetching share one
request, so the server extracts it once.


The quality picker offers Auto above Original, then the ladder
`deriveQualityLadder` builds for the source. Auto's subtitle names what it is
doing right now: `Auto · Direct Play`, `Auto · Original, no re-encoding`, or
`Auto · <rung>` for a transcode (`Auto · Original, re-encoding required`
mainly when nothing says the connection cannot carry the file, since that is
when Auto transcodes uncapped; also when the adaptive ladder has nothing to
offer for this source). Settings shows the same Auto row with the neutral
`Adapts to your connection`, since there is no plan to describe there.

A quality change logs `[PlayerScreen] Quality change: <plan>` and switches,
unless the new plan delivers the same bytes as what is already playing:
`sameDelivery` compares both plans as direct play, or the same HLS strategy
at the same rung, ignoring the reason and the adaptive flag. Auto and
Original often agree on a lossless file, and picking one over the other then
changes nothing about what is on screen. That case does not reopen the
source; it only updates which choice is selected, and logs
`[PlayerScreen] Quality change: <plan> (already playing)` instead.

A fallback (see "Verification" above) keeps the viewer's choice. Under Auto
it lands on `fallbackPlan`'s stepped-down adaptive rung and stays Auto. Under
Original it lands on a transcode at the source resolution with no caps, still
labelled Original. Neither writes the stored default: one file failing here
says nothing about the next. Auto does not change rung again on its own
mid-session; that needs a server-side rendition switch, not built yet.

## Where playback begins

A resume, and a switch into a source that holds real positions (direct play,
a `:full` session), opens the new `Media` with `start` set rather than seeking
after `open`. `Player.open` returns once mpv has queued the file, not once it
has loaded it, and mpv rejects a `seek` until playback is initialized.
media_kit drops that rejection, so a seek sent after `open` only lands when
the source loads faster than the caller waits. It used to wait a fixed 500ms,
and a P2P or cold-transcode open is routinely slower: the resume played from
zero, and the next progress sync saved over the position it had skipped.

A session that answers FULL but whose playlist has no `#EXT-X-ENDLIST` is
opened as a window at the requested position. Servers before the p2p playlist
fix do this for every relayed session: they answer FULL while serving FFmpeg's
own growing playlist, which begins at the resume point, so trusting the mode
put the bar at zero there and saved that over the real progress.
`PlaybackController` reads the terminator from the playlist its readiness
probe already downloads.

Web still seeks after `open`. media_kit ignores `start` for hls.js and clamps
every reported position to it otherwise. `core/player/media_start.dart` makes
the choice for both call sites.

## Which HLS engine plays it on web

hls.js, always, whenever it can run. Not the browser's own HLS engine, and
this is not a preference: a Mydia session is unplayable by one.

A `:full` session publishes every segment of the file in its playlist before
an encoder has reached them, answers `503` with `Retry-After` for one that is
not ready (`hls_controller.ex`), and relocates its encoder mid-flight when the
viewer resumes, so segments arrive from more than one FFmpeg run. hls.js and
mpv retry and carry on. A browser's engine stops: measured on 2026-09-19, a
session resumed at 4:23 froze within ten seconds and never recovered, on iOS
Safari against production and in Chromium's own HLS locally, while the same
file from 0:00 played fine and the same resumed session played straight
through with hls.js in the path. The freeze reads as a stuck spinner with a
full buffer, and progress keeps saving the resume position forever.

media_kit chooses the browser's engine for anything answering
`canPlayType('application/vnd.apple.mpegurl')` non-empty, which is every
WebKit browser and desktop Chromium since 143, and it exposes no knob. So
`core/player/hls_engine.dart` takes the knob: it loads a current hls.js from
`web/hls/` (media_kit bundles 1.4.10, which predates `ManagedMediaSource` and
therefore cannot run on iPhone at all) and then answers `''` for HLS content
types, but only while `Hls.isSupported()` is true. On iOS Safari below 17.1,
which has neither `MediaSource` nor `ManagedMediaSource`, nothing is hidden
and the browser's engine stays the only path there is.

Two consequences worth knowing. The `httpHeaders` media_kit is given only
reach the wire on the hls.js path, through its `xhrSetup`; the browser's
engine drops them and the session rides on the cookie instead. And
`CodecSupport.prefersNativeHls` reads the same patched `canPlayType`, so it
reports the browser's own claim only before `prepareHlsEngine` has run, or in
a browser where hls.js cannot run. Once the override is in place it answers
false, which keeps it true to its name: media_kit is no longer reaching for
the browser's engine.

## Compatibility

Old player, new server: unchanged, byte for byte. New player, old server:
the player requires server 0.15.0 (`Compatibility.minServerVersion`), and an
older server gets the non-dismissible server-update-required verdict. A stream
start against such a server fails instead of degrading.

### HDR claims

The player tells the server which HDR formats it renders correctly
(`player/lib/core/player/hdr_claims.dart`); the server direct plays an HDR file
only to a client that shares a token with it and tonemaps to SDR otherwise.

| Platform | Claims |
| --- | --- |
| macOS, iOS 16+ on the surface | `dolby_vision`, `hdr10+`, `hdr10`, `hlg` |
| Linux on the surface (libmpv with the gpu-next render API) | `dolby_vision`, `hdr10+`, `hdr10`, `hlg` |
| macOS, iOS and Linux on the texture, Linux on an older libmpv, Windows | `hdr10+`, `hdr10`, `hlg` |
| Android | `hdr10+`, `hdr10`, `hlg`, the same as the native mpv path (not yet checked on a device) |
| Web | `hdr10+` and `hdr10` when the display is HDR capable and the browser reports PQ; `hlg` likewise for HLG |

Native clients claim `dolby_vision` only where libplacebo renders: mpv's
legacy `gpu` renderer reaches only the HDR10 base layer of profile 8 and
renders profile 5 with wrong colors. Every playback Player on the texture path
applies `sdrTonemapMpvOptions` (`sdrTonemapMpvOptionsFor` leaves the surfaces
alone, where `target-colorspace-hint` decides), and the stats overlay has an
HDR row showing the format and who tonemapped it. See "macOS video output" and
"Linux video output" below.

Android's claim assumes the zero-copy `hwdec=mediacodec` path renders HDR10
and HLG the way desktop mpv does; nobody has confirmed that on a device yet.
To check one:

1. Generate a 1080p HDR10 clip and a 1080p HLG clip with the ffmpeg arguments
   `Mydia.HdrFixture.hdr10_args(1080)` and `Mydia.HdrFixture.hlg_args(1080)`
   return (`test/support/hdr_fixture.ex`), followed by `-y <out>.mkv`, and add
   both to a library.
2. Play each on the Android device, and on a desktop player as the reference.
3. Screenshot the device mid-playback with
   `adb exec-out screencap -p > android.png` and the desktop the usual way.
4. Compare. Washed out (grey, low contrast) or clipped (flat white highlights)
   on the device means the panel path is wrong: set `androidHdrFormats` to
   `[]` so the server tonemaps to SDR for Android.

## Testing

`flutter test` cannot construct a native `Player`, so the screen's playback
path ends in the error state under test. The decision, the policy and the
controller are therefore tested as units: scripted candidates, scripted
`HealthSample`s, and, in `playback_controller_test.dart`, a `ScriptedMydiaTransport` with a
fake `attach` callback standing in for the screen. Screen tests assert on the
requests that reach the wire.

## Stats for nerds

A device-level flag (`stats_overlay_enabled`, exposed as
`statsOverlayEnabledProvider`) draws `StatsPanel` over the video. There is no
chrome button for it: `SecondaryCluster` already runs at a measured overflow
floor (`chrome_bottom_bar_overflow_test.dart`), so the two entry points are the
settings row and a row `showQualityPicker` adds at the foot of the quality
sheet, since that is where a viewer already stands when wondering why the
picture looks soft.

The panel is fed by two things kept deliberately apart. `buildStatsContext`
composes a `StatsContext` from the plan, the selected tracks and the p2p
status; `PlaybackStatsCollector` samples `FrameStatsSampler` once a second
into a `StatsSample` with a 60-point history. `PlaybackStatsCollector` is
deliberately not `PlaybackMonitor`. `_startVerification` arms the monitor
only for a server-backed, non-cast source (a downloaded file skips it via
`_isDownloadedSource`; a cast session never reaches `_startVerification` at
all, since `_buildBody` branches to the cast placeholder first), its
dropped-frame figure is a delta whose baseline resets per verification
generation, and its lifetime is a verification window, not a playback
session. Arming it more widely would change what `AdaptationPolicy`
observes. The collector instead borrows `FrameStatsSampler` one layer down,
which already returns cumulative counters, already has native, web and stub
implementations, and already answers null on a failed property read rather
than zero.

`StatsMetrics.tvMinHeight`, `fullMinHeight` and `compactMinHeight` are
minimums: the least available height worth drawing a density in, never a
height the panel renders at. An earlier revision declared rendered heights
and could not make them hold, because the Why row's text length varies with
the adaptation reason and rows appear or disappear with what the platform
can report. The panel sizes to its content and scrolls the row region
(`Flexible` plus `SingleChildScrollView` inside `StatsPanel.build`) once
content exceeds the box; the header, the divider, the compact footnote and
the remote hint stay pinned outside that scroll region.

`tvMinHeight` (599) is set to the tv panel's own measured content height on
purpose, so a television never scrolls its stats: a D-pad cannot scroll an
unfocusable scroll view, and the remote tier deliberately draws no
focusable controls at all. It also has to stay above 412, the available
height `stats_metrics_test.dart` gives a 1280x650 D-pad viewport, or that
viewport would resolve to the tv density instead of falling through to
full, breaking the test that asserts the fallthrough.

Every row's height is a function of font and density alone, never of the
string. That is why `StatsPanel._row` lays the pill and value out in a
`Row` with the value wrapped in `Flexible`, not a `Wrap`: a `Wrap` can push
the value onto a second line when it and the pill do not both fit, which
makes the row's height depend on the string currently in it. `Flexible`
keeps the pill and value on one line always, ellipsizing an overlong value
instead of reflowing it. This is load-bearing for the tv tier's "never
scrolls" guarantee above, which only holds if every row, not just the ones
drawn at tv density, has a height fixed by font and density alone.

A row with no value is omitted, never dashed (`statsRows` in
`stats_report.dart`): a dash beside a label reads as a fault in the player,
not as "nothing to report," and the copy payload carries the field either
way. `whyDetail`, the raw string `AdaptationPolicy` already builds for its
own `debugPrint`, reaches `statsClipboardText` and the clipboard only; it
never becomes a row. That split, a one-sentence `why` on screen and the
full detail one copy away, is what justifies the copy button existing at
all.

`PlaybackStatsCollector.rebind()` is called once, inside `_switchSource`,
rather than at each of its three call sites (a fallback, a quality change,
a seek restart past a WINDOW playlist). Without it, the next sample after a
switch diffs the new source's cumulative dropped-frame count against the
previous source's baseline and reports a spike that never happened. Calling
it centrally means a future switch path inherits the reset without the
caller having to remember it.

`_lastFallback` is cleared on a genuinely fresh media item but preserved
across a fallback's own source switch (the `isSourceSwitch` guard in
`_initializePlayer`). `go_router` keys the player page by route pattern, not
the resolved path, so a later episode advance within a season (see "Episode
advance reuses the player screen" below) reuses the same `PlayerScreen`
state rather than rerunning `initState`, which is exactly the moment a stale
Why message would otherwise outlive the file it explained if the clear were
unconditional.

Known gap, left as is rather than patched: a 1280x720 television leaves
482px of available height (720 minus the 64px top inset minus the desktop
tier's 174px corner inset), which is below `tvMinHeight` (599). A common
Android TV resolution therefore resolves to the `full` density and draws
11.5px label text meant for a desk, not a couch across the room. Fixing it
properly means letting the remote tier keep tv typography while showing
fewer rows at short viewports, a fourth density rather than a constant
change, and it has not been built.

One more thing worth knowing before trusting a height measured in
`flutter test`: this repo has no `flutter_test_config.dart` calling
`loadAppFonts()`, so tests render text with Flutter's fallback test font,
whose glyphs run noticeably wider than the real ones. A layout that is
text-driven, like this panel's rows before the scroll fix above, measures
taller in a test than it ever renders on a device.

## The subtitle a show opens on

The media-file document carries `preferredSubtitle`: mode `OFF` for an
explicit off, `TRACK` with a language and its flags for a track to find, and
nothing at all for no opinion. `subtitle_preference.dart` turns that into a
preference, and `_applySubtitlePreference` runs off a track-list revision
rather than from `_initializePlayer`, because the list is what it matches
against and in direct play that list is mpv's, published asynchronously after
`open()`. Nothing is spent when there is nothing to apply to: a descriptor
that matches no track, or a revision arriving before there is a player, leaves
`_preferenceAppliedForPlayback` unset so the next revision still gets its
chance. It is set before the await rather than after, because media_kit
revises its track list several times per playback and a revision landing
mid-apply would otherwise race the first one.

In native direct play the apply also waits for the open to get past mpv's
probe (`awaitRealTracks`, capped at 3 s). Before that the list on screen is
the server's fallback, and a match there used to fetch from the server a
stream mpv was about to show by itself: measured 2026-09-23, an 8-10 s
server-side extraction with "Loading subtitle..." up over subtitles already
on screen, then a duplicate `sub-add` and a rebuffer. The match is made on
the server's tracks, which carry the flags, and translated to mpv's own
track by stream index (`preferenceTarget`, `nativeTwinOf`); a sidecar is
selected as itself. The progress toast only appears when a selection
actually has to fetch something. `[PlayerScreen] Subtitle preference
applied: <name> via mpv|server` says which path ran. The same wait applies
after a source switch on the same player: `_attachSource`'s native branch
starts its own `awaitRealTracks` without awaiting it, so the switch itself
returns immediately while the wait settles in the background. An
open-scoped epoch (`_tracksSettleEpoch`, closed by `_beginTracksSettle` and
reopened by `_settleTracks`) makes sure only the latest open's wait can mark
the gate settled, so a slow wait left over from a switch a newer one
superseded cannot settle the newer file's still-unprobed list.

The match is ranked, not filtered. Language has to agree first —
`subtitlePreferenceLanguageEquals`, which folds ISO 639-2/B against /T because
Matroska writes one form and ffprobe the other, and which refuses `und` and an
empty tag. Deliberately not `subtitleLanguagesCompatible` from the track
builder: that one treats `und` as compatible with anything, which is right for
carrying a known track across a quality switch and wrong here, where it would
attach every untagged track to every preference. Then forced (+8),
hearing-impaired (+4) and the remembered title (+2), with a non-forced track
taking a tie (+1) so an unflagged list still resolves to the full-dialogue
track rather than the signs-only one. Forced weighs most because it is the flag
that decides whether the viewer sees the episode or only its foreign dialogue.

Two things make a partial match normal rather than exceptional. An mpv-native
track reports no disposition at all — media_kit publishes its language and
title and nothing else — so a pick on one is translated through its stream
index to the server's own track, which does have the flags, and a track that
cannot be translated stores its language and title with both flags false; the
title tiebreak is what resolves it on the next episode. And a season whose
files disagree about SDH tagging should still keep showing the viewer's
language, which it does.

**An applied preference is not written back.** It is a choice being restored,
not a new one, so only a pick the viewer made — the sheet's tile, or a remote
`selectTrack` — reaches `_rememberSubtitlePreference`, and only once the apply
has returned and the selection is still the one showing. Writing a restore
back would let the first episode whose track list lacks the remembered title
degrade what is stored for the rest of the show. An explicit Off is a
selection like any other, but only from a path that gets to make one. Picked
remotely, or from the sheet once a selection is in flight or already applied,
it is remembered as OFF, and it has to be applied rather than left alone,
since mpv's own default-disposition pick is exactly what switches a subtitle
on unasked in direct play. An Off tapped on the sheet from a clean state —
nothing applied, no attempt pending — is a known gap: a pre-existing selection
guard reads it as a no-op, so nothing is stored. That guard is being followed
up.

The preference is refetched with each file's media-file document rather than
carried in memory, so an episode change needs no handoff. A quality switch is
a different case and does carry the current choice; see "The switch".

## Who draws subtitles

media_kit builds `Player()` with `libass: false`, which sets mpv's
`sub-visibility=no`: mpv draws nothing, and media_kit_video's `SubtitleView`
draws `sub-text` instead. `sub-text` is text, so a bitmap track (PGS, VobSub,
DVB, XSUB) showed nothing, in direct play as much as when streaming.
`subtitle_render.dart` watches mpv's own `current-tracks/sub/codec` and turns
`sub-visibility` on while a bitmap track is active, off for text, so the two
renderers never draw the same track and Android needs no libass font asset.

It has to be mpv's property. media_kit's `stream.track` records a `sub-add`ed
track exactly as the app handed it over, with no codec, and never hears about
a default track mpv selects on its own when a file opens.

### On web, the browser draws them

None of the above applies in the browser, where there is no mpv and
`SubtitleView` is fed by a handler that cannot work. media_kit attaches a
picked track to the `<video>` as a `<track>` child, leaves it `hidden`, and
pushes cues to Flutter from its own `cuechange` listener, which reads
`activeCues.dartify` without calling it and throws `NoSuchMethodError` on
every cue (its author marked it "UNTESTED"). Measured 2026-09-19: the track
attaches, all 1080 cues parse, one is active at the right moment, and the
screen stays blank.

`subtitle_cues.dart` hands the drawing to the browser instead. After a pick
takes effect it disables every text track on the element and shows the last
one, which is the one media_kit just appended; after "Off" it disables them
all. That second half is not symmetry for its own sake: media_kit does
nothing at all for `SubtitleTrack.no()` on web, so without it subtitles could
be turned on and never off again. It also drops media_kit's `cuechange`
listener from the track it shows, which is what stops a `NoSuchMethodError`
per cue reaching the console for the length of a film.

Cues are drawn in the browser's own style, and the player has no subtitle
appearance settings to honour, so nothing is lost there today. They sit at the
bottom of the video, where the OSD covers them while it is up.

## Episode advance reuses the player screen

go_router keys `/player/:type/:id` by the route pattern, not the resolved
path (`go_router/lib/src/match.dart:231`). A pushed page is keyed per push
instead, so the *first* advance out of a player opened with `context.push`
(the usual entry point) still builds a whole new `PlayerScreen` State --
`test/core/router/player_route_handoff_test.dart` pins this. Every advance
after that goes between two declarative player locations with the same
pattern key, so navigating from one episode to the next (up-next, the next
and previous buttons, a remote `LoadContent`, a deep link while playing)
updates the existing `PlayerScreen` State instead of building a new one.
`didUpdateWidget` notices the changed `mediaType:mediaId:fileId` and
`_switchToFile` does the per-file work:

1. Save the old file's progress, addressed by the *old* widget's ids
   (`widget` already names the new file by then).
2. Stop verification and up-next, end the old HLS session, dispose the player.
3. Re-run `_initializePlayer`, whose `_resetPerFileState` clears every
   per-file field.

The screen-scoped pieces stay attached: fullscreen, the window sizer, the
presentation lease (system bars hidden, and landscape on phones) and the
media proxy hold. A per-file page key would give
each episode a fresh State, but its `dispose` would exit fullscreen and hand
the window back on every advance.

Every await in the load path checks `_loadGeneration`, so a slow answer for a
file the viewer already moved past is dropped instead of landing on the new
one.


## macOS and Windows video output

On macOS every file plays through mpv's `gpu-next` output in a platform view,
not through media_kit's texture. libplacebo renders over Vulkan (MoltenVK) into
a Metal layer that macOS composites with EDR, so HDR highlights go brighter
than UI white on a screen with headroom, and libplacebo tonemaps to SDR on a
screen without. The design is
`design/specs/2026-11-17-player-apple-hdr-output-design.md`. iOS shares the
same path. Windows has its own native side, described under "The Windows
surface" below. Linux has its own path on Wayland, described under "Linux
video output". Every other platform keeps media_kit's `Video` widget and
stock libraries.

### Screen wakelock and backgrounding, on either output

Keeping the screen on while playing and pausing when the app goes to the
background (`paused` or `detached`, never `inactive` or `hidden`; playback
that starts while already there is paused once its position first moves, so
a source switch still sees the advance it waits for, and not before an
in-flight switch has landed) are
`PlaybackSessionPolicy`'s (`core/player/playback_session_policy.dart`), one
per `Player`. `PlayerScreen` creates and disposes it in `_setPlayer`, the only
writer of `_player`. media_kit's `Video` has its own copies of both rules and
is built with them off (`wakelock: false`,
`pauseUponEnteringBackgroundMode: false`): the surface never builds `Video`,
and before this it played with the screen auto-locking and carried on as audio
in the background. The wakelock is a process-wide count
(`ScreenWakelockCounter`), so a superseded load releasing cannot turn the
screen off under its replacement. iOS `BackgroundSuspension` still stops the
GPU output natively, since `didEnterBackground` can arrive before Dart sees
`paused`. The log carries `[Playback] wakelock on`/`off`,
`[Playback] paused for background` and `[PlayerScreen] Video output: ...`.
Design: `design/specs/2026-12-06-player-playback-session-policy-design.md`.

### The surface path

`PlayerVideoSurface` (`presentation/widgets/video_surface/`) is an
`AppKitView` for the `mydia/mpv-surface` platform view, with
`MydiaSubtitleView` (text subtitles) and the chrome stacked over it. The
native side is `MpvSurfacePlugin`, which talks to libmpv through the
player's handle, and `MpvHostView`, the layer-backed view mpv embeds its own
view into. The screen builds no `VideoController` on this path.

The plugin is one Swift source for iOS and macOS. Its core
(`darwin/MpvSurface/MpvSurfacePlugin.swift`, with `MpvApi.swift`) is in both
Runner targets; `MpvHostView` and the `MpvSurfacePlugin+iOS` or `+macOS`
extension (registration, view creation, the screen read, and on iOS
backgrounding through `BackgroundSuspension`) live in each
`<platform>/Runner/MpvSurface/`. The core's `#if os()` sections are only the
imports, the stored properties and `init` parameters one platform has, and
the background checks, which are always false on macOS. The tests split the
same way: `darwin/RunnerTests/` for the shared behavior, and a platform file
in each `RunnerTests`.

- `attach` writes `wid` (the host view's pointer), then the options in
  `surfaceAttachOptions()` (`core/player/surface_attach_options.dart`), then
  `vid=auto` last, because mpv creates the output when `vid` turns on and
  reads everything else at that moment. The list restores mpv's own defaults
  for the quality options media_kit lowers for its texture
  (`hdr-compute-peak=no` among them). mpv refusing `wid` or `vid` fails the
  attach, which falls back to the texture for that playback; a refused
  option is only logged. No reply within 5 seconds falls back the same way.
- `awaitVideoOutput` runs once the source's tracks are known, and polls for
  up to 2 seconds. Once `track-list` lists a video track it answers
  `started` when `current-vo` is set, and `failed` once mpv deselects the
  video track (`vid` reads `no`, or no video entry in `track-list` is
  selected, which is how mpv gives up on an output that failed to
  initialize). A list with tracks but no video (audio only) answers
  `started` at once. Neither answer by the deadline, including a track list
  still empty, is a timeout. A playback fault reported while this runs waits
  for the answer: the texture fallback replaces any transcode it asked for.
- `detach` sets `vid=no` and waits for `current-vo` to clear, so the output is
  gone while its host view still exists. Both dispose paths call it before
  `player.dispose()`. The plugin gives up after 3 seconds; if the output is
  still there it keeps the host views alive for good, since mpv may still reach
  them. The Dart side waits for the reply for at most 7 seconds, then disposes
  anyway: the plugin's serial queue may hold an `awaitVideoOutput` (2 seconds)
  ahead of the detach's own wait (3 seconds), and giving up sooner would free
  the mpv handle while the queue still reads it. A host view leaving its window
  without a detach (hot restart, an error path) detaches from
  `viewWillMove(toWindow: nil)`.
- `target-colorspace-hint` starts off and `MpvSurfaceBinding` turns it on
  once `videoParams` reports a PQ or HLG source (`colorspaceHintFor`), so
  only HDR gets the PQ or HLG swapchain that macOS composites with EDR. SDR
  must keep it off. With it on, libplacebo picks MoltenVK's BT.709
  swapchain, which tags the layer `kCGColorSpaceITUR_709`, and ColorSync
  decodes that with a pure 2.4 power: mid grey 11% and shadows 60% darker
  than the sRGB swapchain, where mpv renders SDR as-is, like the texture
  path. The switch reconfigures the output while the first frame is still
  paused.
- MoltenVK sets the layer's PQ colorspace, EDR metadata and
  `wantsExtendedDynamicRangeContent` on mpv's VO thread, which has no run
  loop, so Core Animation does not reliably send them to the window server:
  the layer reads back as EDR in-process while macOS never raises the
  screen's headroom, and PQ highlights clip at SDR white. The plugin's
  once-a-second tick calls `MpvHostView.commitEdrState`, which turns the
  flag off and on again from the main thread whenever a layer's EDR state
  changed. Setting the same value again does nothing; Core Animation only
  sends a change. Without it the headroom stayed at 1.2 in three runs out of
  three on an M2 Pro XDR panel; with it, it rose past 5.
- mpv's embedded view overrides `mouseDown` and accepts first responder, so
  `MpvHostView.hitTest` returns nil: every click over the video goes to
  Flutter, which owns the player's gestures. Before that, a click on the
  video reached mpv instead, double-click to fullscreen did nothing, and the
  click made mpv's view the key view, so the arrow keys stopped reaching
  Flutter. A host view leaving its window while it or mpv's view holds focus
  hands it back to the Flutter view (`focusFallback`).
- mpv sets the Dock icon to its own each time its mac output configures,
  unless `MPVBUNDLE=true`. `AppDelegate.init` sets it before any player
  exists.
- Fit and fill are mpv's `panscan` (0.0 and 1.0), sent through the plugin.
- An event channel reports the window's screen and its EDR headroom
  (`edrHeadroom`, `potentialHeadroom`) for the stats HDR row, which reads
  `HDR output, PQ, headroom Nx` when mpv's target is PQ or HLG and the
  headroom is above 1, and adds `RPU applied` when mpv reports the
  `dolbyvision` color matrix. The full panel (not compact, not tv) also
  has a Color row, the source's `video-params` and the output's
  `video-target-params` in mpv's own names (`bt.709, bt.1886 → bt.709,
  bt.1886`, with a peak in nits on a PQ or HLG end), for every video, and
  a Display row with the current and potential headroom (`EDR headroom
  9.7x of 16.0x`) on the surface. Both go into the copied stats.

`core/player/video_output.dart` decides the path for each playback, and the
device profile uses the same resolution, so the HDR formats the player claims
match the output that renders them (`surface_hdr_claims.dart`). The surface
claims `dolby_vision` ahead of `nativeHdrFormats` on macOS, iOS 16+ and
Windows (`windowsHdrFormats`), and on Linux under the conditions in "Linux
video output" below (`linuxHdrFormats`); the texture path claims
`nativeHdrFormats`, and
`syncSurfaceProfileHdrFormats` keeps `DeviceProfileHolder.instance` in sync
(dropping `dolby_vision` and clearing `FetchLog`) whenever the legacy output
hatch is toggled or a surface failure falls back to the texture path.

### The escape hatch and the automatic fallback

Settings, Diagnostics has "Use the legacy video output", stored under
`legacy_video_output` (bool, default false; a stored `legacy_mac_video_output`
is honored while the new key is absent). On, the next playback uses the
texture path and the stock media_kit behaviour; it is for a viewer whose video
looks wrong or does not start. The row under it says which output the next
playback is set to use, from the switch and any recorded failure. It is not
the renderer of a playback in progress: one that fell back only for itself
(below) still reads `gpu-next` there.

When `awaitVideoOutput` reports that mpv rejected `gpu-next`, the screen
detaches, rebuilds the playback on the texture path, and records the running
app version under `mac_surface_failed_version`, a key that kept its macOS-era
name on every platform and is read through
`SettingsService.getSurfaceFailedVersion`. Later playbacks on that version
go straight to the texture path, the stats Why row says the HDR renderer
could not start, and Diagnostics shows "(fallback recorded)". An app update
changes the version, so the surface gets one more try.

An output that is merely not up after 2 seconds also falls back to the
texture path, for that playback only. Nothing is recorded, so a slow but
healthy start never turns HDR off until the next update.

### The Windows surface

On Windows the same `MpvSurface` interface
(`core/player/mpv_surface_channel.dart`) is implemented by
`windows/runner/mpv_surface/mpv_surface_plugin.cpp`, so the player screen has
one code path for both surfaces. There is no platform view, so the `viewId`
passed to `attach` is ignored. mpv runs `gpu-next` on d3d11 and draws into a
host window; the design is
`design/specs/2026-12-06-player-windows-hdr-output-design.md`, whose "Spike
findings" record what was verified.

- The host window is borderless, black, unowned and `WS_EX_NOACTIVATE`, and
  returns `HTTRANSPARENT` from `WM_NCHITTEST`, so input always reaches
  Flutter. It is unowned because Windows always keeps an owned window above
  its owner. The runner re-places it directly behind the Flutter window on
  every `WM_WINDOWPOSCHANGED` and mirrors the Flutter window's topmost state.
  The first `attach` creates it and a later one reuses it. A `detach` whose
  output cleared destroys it; one that timed out hides it and keeps it for
  the life of the app, since mpv may still render into it.
- While a player is attached the Flutter window is made see-through, so the
  video shows under Flutter's chrome and overlays. `SetTransparent` turns on
  DWM blur-behind with an empty region (`DwmEnableBlurBehindWindow` with
  `CreateRectRgn(0, 0, -1, -1)`), and the player route clears to
  `Colors.transparent`. `DwmExtendFrameIntoClientArea` does not work: since
  Windows 8 the extended frame shows the caption color, not what is behind
  the window. `detach` turns blur-behind off again.
- `attach` follows the macOS order (`wid`, then `surfaceAttachOptions()`,
  then `vid=auto` last), and `detach` sets `vid=no` and waits for the output
  to clear before the host window goes away.
- A `display` event stream reports the screen's HDR headroom. The stats HDR
  row words it `HDR display, pq, 3.0x` on Windows (`statsHdrOutputWindows`)
  where macOS reads `HDR output, PQ, headroom 3.0x`.
- The legacy switch and the failure marker above apply on Windows too: the
  switch puts the next playback back on media_kit's texture path.
- Unlike macOS, an attach mpv refused records the failure marker on Windows.
  The plugin fails the attach on any option mpv refuses (`attach-failed`),
  and the next playback on this libmpv would be refused the same way. Only
  that refusal records (`surfaceAttachFailureRecords`), and so does an attach
  that succeeded but whose `awaitVideoOutput` then reports `failed` (mpv
  accepted the options and never brought up the video output). A host window
  that could not be created or made transparent (both `host-failed`), an
  attach with no reply within 5 seconds or a detach that came first falls back
  for that playback only.
  There is no platform view to wait for, so an attach started while the
  window is minimized, or behind the cast placeholder, does not time out.

### The libmpv build

This section is about macOS and iOS; Windows has its own libmpv, covered in
`packaging.md`. Stock libmpv cannot embed `gpu-next` on macOS: its mac output
ignores `wid` and opens a window of its own. The app therefore ships a
`video-hdr` build from the fork `getmydia/libmpv-darwin-build` (branch
`mydia/video-hdr`), consumed by `packages/media_kit_libs_macos_video_hdr`
through `dependency_overrides`. It adds libplacebo (with shaderc), MoltenVK
linked directly (no Vulkan loader), and a patch that makes `wid` an `NSView`
host. The package README lists the Apache-2.0 notices.

To bump it:

1. In the fork, rebase or change the patch, and build the `video-hdr` tarball.
2. Before tagging, run `smoke/run.sh <tarball>` on a Mac with an EDR display,
   unlocked and awake. It embeds the build in a window, plays a calibrated
   clip and must report `current-vo=gpu-next` and a PQ swapchain. The fork's CI
   runners have no usable Metal device, so this step is manual.
3. Tag `v<upstream>-mydia.<n>` and publish the release.
4. In `packages/media_kit_libs_macos_video_hdr/macos/Makefile`, set
   `MPV_XCFRAMEWORKS_VERSION` and `MPV_XCFRAMEWORKS_SHA256SUM`, delete
   `macos/.cache` and `macos/Frameworks`, and run `pod install` in
   `player/macos` (the podspec's `make` fetches the frameworks; an
   incremental build may skip it), then rebuild and run the integration test
   below.

### Size

The `video-hdr` frameworks add about 28 MB to the app over media_kit's stock
`video-default` v0.6.0 build: their macOS slices total 73.5 MB against
44.8 MB. libplacebo with shaderc is 19.2 MB, MoltenVK 9.4 MB, and mpv grows by
2.1 MB. A release build of the app measured 224 MB (`du -sh` of
`Mydia Player.app`, 2026-11-17).

### macOS keeps Dart off the main thread

`macos/Runner/Info.plist` sets `FLTEnableMergedPlatformUIThread` to false.
Flutter 3.47 runs Dart on the macOS main thread by default
(`FlutterEngine.mm`, `mergedPlatformUIThread = YES` unless that key says
otherwise), and media_kit calls libmpv synchronously from Dart. mpv's mac
video output, used by the HDR surface (`player_video_surface.dart`), does
`DispatchQueue.main.sync` while it is created and destroyed, so a media_kit
call waiting on mpv's core from the main thread while the output waits on the
main thread deadlocks. With the threads apart, the main thread stays free for
mpv. Flutter logs a deprecation warning for the key at startup; if a release
removes it, the surface needs another answer before upgrading.

The window has to work around the same choice. window_manager 0.7's
nativeapi calls AppKit synchronously on whatever thread calls it, and from
Dart's thread it cannot even find the window: `getCurrent()` returns nothing.
So on macOS every window call and window event goes through
`macos/Runner/WindowPlugin.swift` on `dev.mydia.player/window`, whose handlers
run on the main thread (`lib/core/window/mac_window_channel.dart`,
`nativeWindowController()`). Windows and Linux still use nativeapi. A new
window operation needs a method there too; one that only goes through
nativeapi silently does nothing on macOS.

Two more rules follow from the same `DispatchQueue.main.sync`:

- `MpvSurfacePlugin` never calls mpv on the main thread. Every write and read
  runs on its serial queue `dev.mydia.mpv-surface`, and replies hop back to
  main. A RunnerTests case asserts it.
- `mpv_terminate_destroy` must not run on the main thread either. media_kit
  calls it from Dart a few seconds after `player.dispose()`, which is safe
  only because Dart is off main, and because `detach` has already destroyed
  the output by then, or, when it timed out, kept the host views it may
  still reach alive.

### The integration tests

`integration_test/mac_surface_test.dart` drives the real `PlayerScreen`, a
real `Player`, the plugin and the shipped libmpv against local clips:
HDR10 through `gpu-next` with a PQ target, SDR, fill, text subtitles,
fullscreen, closing mid-playback, a source switch, ten open-and-close cycles,
and the escape hatch. It runs on a Mac only and is not part of CI.

CI has no macOS runner this file can use. The `Test / macOS native` job runs
on a hosted virtual machine whose only GPU is Apple's paravirtual device, and
both video outputs kill the app there: gpu-next segfaults inside MoltenVK on
its first texture upload, and media_kit's texture path finds no accelerated
OpenGL pixel format and traps in `OpenGLHelpers.createPixelFormat`. The file
detects that GPU and skips every case, so running it on such a machine is
harmless and tests nothing. What the job does run is `RunnerTests`
(`macos/RunnerTests` plus the shared `darwin/RunnerTests`, through
`xcodebuild test`), which covers the surface plugin and the window plugin
without playing video. `Test / iOS native` runs the iOS `RunnerTests` the
same way on a simulator. Linux playback is the
only real playback CI covers (`testing.md`, "The playback E2E"). Prepare
all the fixtures first: the generator writes every clip but `sdr_subs.mkv`,
which the second step muxes (through `nix shell nixpkgs#ffmpeg-full` when no
local ffmpeg exists, as the generator does):

    scripts/generate-hdr-fixtures.sh ~/mydia-hdr/fixtures
    cd ~/mydia-hdr/fixtures
    printf '1\n00:00:00,000 --> 00:00:10,000\nMydia surface subtitle check\n' > subs.srt
    ffmpeg -i sdr_testsrc.mp4 -i subs.srt -map 0:v -map 1:s -c:v copy \
      -c:s srt -metadata:s:s:0 language=eng sdr_subs.mkv
    cd -
    cd player
    flutter test integration_test/mac_surface_test.dart -d macos \
      --dart-define=MYDIA_HDR_FIXTURES=$HOME/mydia-hdr/fixtures

With `MYDIA_HDR_FIXTURES` set, a missing clip fails the run; on the default
path it skips. Keep the displays awake for the whole run: if every display is
asleep when the output starts, mpv waits for a display link that never fires.
On a Mac without Xcode, build the test into an app on one that has it:

    flutter build macos --debug --target integration_test/mac_surface_test.dart \
      --dart-define=MYDIA_HDR_FIXTURES=<fixtures path on the target Mac>

The define is compiled in, so it names the directory on the Mac that runs the
app (leave it out to use that account's `~/mydia-hdr/fixtures`). Copy the app
over and, from the directory holding it, run
`"./Mydia Player.app/Contents/MacOS/Mydia Player"` (quoted: both names have
spaces). The results print to stdout.

`integration_test/windows_surface_test.dart` is the Windows counterpart: the
real `PlayerScreen`, `Player` and plugin against the same clips, through the
host window. `integration_test/windows_libmpv_test.dart` checks the
bundled libmpv's version and that it accepts `vo=gpu-next`, without opening
media; `windows_surface_test.dart` is the one that exercises playback. Unlike the macOS file, both run in CI: the
`test-windows-native` job in `.github/workflows/ci-player.yml` runs them on a
hosted runner (no GPU, so d3d11 is WARP and the display is SDR), uploads the
mpv logs and, from `tool/capture_screen.ps1`, screen captures of the composed
desktop that show whether the transparent Flutter window sits over the host
window. A manual (`workflow_dispatch`) run also builds the surface test as a
standalone profile app, the `windows-surface-test-app` artifact, for a
machine with Windows HDR on: it reads clips from `C:/mydia-hdr/fixtures`
and writes mpv logs to `C:/mydia-hdr/logs`; run `mydia-player.exe` from a
console to see the results. HDR output itself is only checked there and on
the maintainer's hardware. The same job first builds and runs the runner's
C++ unit tests (`windows/runner/tests`, GoogleTest under ctest); they also
configure standalone on Linux with `cmake -S windows/runner/tests`.

## Linux video output

On a Wayland session whose compositor speaks `wp_color_management_v1`, the
player renders mpv's `gpu-next` into a colour-managed subsurface instead of
media_kit's texture, so HDR reaches the display as PQ. The plugin is
`linux/runner/mpv_surface/`, on the same `mydia/mpv-surface` channel as macOS
(the channel contract heads `mpv_surface_plugin.h`). X11, a compositor without
colour management, or no 10-bit EGL config leaves the texture path. For an
HDR source the stats Why row names the missing colour management; the other
two have no row.

### The subsurface

Each player handle gets one `wl_subsurface` placed **below** the toplevel and
desynced from it, with a 10-bit RGBA1010102 EGL window surface. mpv's render
API draws into it on its own thread. Flutter's own content is a sibling
subsurface above it, so the player chrome, subtitles and the stats panel
composite over the video through the transparent pixels Flutter leaves where
the video goes. The subsurface has an empty input region, so pointer and touch events
land on Flutter, and an opaque region covering the video rect. As soon as
the render context is up the surface presents one frame cleared to opaque
black, so the box is black rather than see-through while the file opens; it
does not count as a video frame for `awaitVideoOutput`.

While a video is attached the plugin adds the `mydia-video` style class to the
window (`my_application.cc`), which makes the window background transparent.
That rule is load-bearing twice: without it GTK paints the window background
over the video, and GTK derives the toplevel's opaque region from it, so the
compositor would skip drawing what is below.

### Colour

`target-colorspace-hint=yes` (sent by Dart for PQ and HLG sources) is the
plugin's own option: it picks the target from the output's description
rather than passing the hint to mpv, which has no Wayland window here to tag.

| Output | Surface tag | mpv options |
| --- | --- | --- |
| HDR mode, HDR source | bt2020, st2084_pq, luminances 0 / 10000 / 203 | `target-prim=bt.2020`, `target-trc=pq`, `target-peak=<peak>` |
| SDR mode, or an SDR source | untagged | `target-prim`, `target-trc`, `target-peak` all `auto` |

The HDR tag is always min 0, max 10000, reference 203, which is what mpv puts
on its own Wayland window. The peak is the output's peak on libplacebo's
203-nit reference scale:

    peak = (max - min) * (203 - min) / (ref - min) + min

where `max` is the description's target max luminance when non-zero and its
max luminance otherwise. `target-peak` is an integer option, so the value is
rounded and clamped to 10..10000. An output that reports max 10000 and
reference 406 (a Mutter session with the HDR brightness raised) gets 5000;
headless Mutter's reference 203 gives 10000. When the output switches between
HDR and SDR mode mid-playback the plugin retags the surface and resets the
options without a fallback.

Display events carry no handle: the newest attachment's output stands for
the window. Only `surfaceLost` names a handle.

`appliedTarget` returns the options in mpv's spelling (`bt.2020`, `pq`, an
integer peak, `tagged: true`), or `auto` / `auto`, a null peak and
`tagged: false` while mpv picks the target itself. The render API has no
`video-target-params`, so this is what the stats and the integration test
read.

### Geometry

`setRect` carries the video rect in Flutter logical pixels, global to the
view. The plugin adds the FlView's origin inside the toplevel surface (the
CSD shadow margin, which changes on maximize and fullscreen), re-read on every
call rather than cached, and scales by the device pixel ratio over GDK's
window scale factor (Flutter logical pixels to device pixels, then to the
surface's logical pixels), rounding each edge rather than the size so
adjacent rects meet. The view's `size-allocate`
signal re-places every attached surface (`PlaceAll`), because a maximize or
unmaximize moves the FlView without Flutter sending a new rect.

### Attach, detach and the fallback

The order matches macOS: attach writes the options, builds the surface, then
sets `vid=auto`; the screen awaits `awaitVideoOutput` (up to 2 s, and one
presented frame) before it treats the surface as live. Detach sets `vid=no`,
waits up to 2 s for the output to go, tears down, and replies within 3 s. A
source switch detaches the old handle before the new one attaches.

What records `mac_surface_failed_version` and what does not:

- `attach-failed` from the plugin: records, as on Windows and unlike macOS.
  The plugin names the failed step and tears down whatever it built.
- `window-gone` from the plugin (an attach after the window was destroyed):
  falls back for that playback only.
- `awaitVideoOutput` answering `failed`: falls back for that playback only,
  unlike macOS. The attach already built the gpu-next render context, so a
  deselected video track is almost always the file, and one bad file must
  not turn HDR off until the next update.
- An output not up after 2 s: falls back for that playback only.
- `surfaceLost` (the render thread failed after a good start): the plugin
  detaches and the screen falls back for that playback only.

A fallback that records nothing still moves the device profile's HDR claim
to the texture's (`syncSurfaceProfileOutput`), so what this playback
negotiates next does not claim `dolby_vision` for an output that no longer
renders it. The next surface that starts moves the claim back.

To drive the fallback by hand, start a debug build with
`MYDIA_FORCE_SURFACE_FAIL=1` in the environment. Every attach then fails
before anything is created, the screen falls back to the texture, and the
failure is recorded for the running version. The switch is compiled out of
release builds (`#ifndef NDEBUG`), so the Flatpak and AppImage ignore it.

### Claims

On the surface, with `gpuNextRenderer` true, Linux claims `dolby_vision`,
`hdr10+`, `hdr10` and `hlg`. The claim does not depend on the output's HDR
mode, since an SDR output gets a tonemapped picture rather than the wrong
one. The texture claims `hdr10+`, `hdr10` and `hlg` even on a gpu-next
libmpv. media_kit creates its render context without
`MPV_RENDER_PARAM_RENDERER`, so mpv tries `gpu-next` first and falls back to
`gpu`, which ignores the RPU, only when `gpu-next` is unavailable. Nobody has
verified that the RPU survives media_kit's texture, so it claims none. The claim follows the output path like macOS's, so the legacy switch or
a recorded failure drops `dolby_vision`. The claim is gated on
`linuxDolbyVisionVerified` (`lib/core/player/hdr_claims.dart`), set after the
Dolby Vision 8.1 and profile 5 cases passed on real hardware and the
Flatpak's libmpv reported `gpu-next` and a `dolbyvision` matrix. Without
`gpuNextRenderer`, or on the texture, the claim is `hdr10+`, `hdr10` and
`hlg`.

### The libmpv build

The surface needs mpv's render API to take `MPV_RENDER_PARAM_RENDERER`
`gpu-next`, which no release has yet: the Flatpak and AppImage build mpv at
the commit pinned in the Flatpak manifest (`flatpak/dev.mydia.player.yml`),
which `appimage/pins.sh` reads (client API 2.7). `eligibility`
checks `mpv_client_api_version()` is at least 2.7, then creates a throwaway
player and a `gpu-next` render context on a 1x1 pbuffer on its own thread.
Either failing sets `gpuNextRenderer: false`, which keeps the texture path
and the narrower claim. The plugin logs
`mpv_surface: eligibility surface=1 gpuNextRenderer=1 reason=none` once,
which is the quickest check of a packaged build.

### Stats

On the surface the HDR row reads "HDR output, PQ, peak N nits" when the
output is in HDR mode and the applied transfer is PQ, with "RPU applied" for
Dolby Vision; in SDR mode it reads "tonemapped by player (libplacebo)". The
Display row shows the output description (primaries, transfer, reference
and max luminance), or SDR. The Color row names the source side and, as the
output side, the target the plugin applied (`appliedTarget`), since the
render API has no `video-target-params`; with an `auto` target it names
only the source.

### Building on a NixOS host

The host build needs gtk3, libsecret, wayland, wayland-protocols, libepoxy
and libmpv at the pinned commit, which nixpkgs does not ship. A scratch
`shell.nix` (kept out of the repository) works: `mkShell` with those
packages, plus a libmpv built from the pinned commit by overriding
`mpv-unwrapped`'s `src` and `version`, and a hand-written `mpv.pc` pointing
at it.

One trap: Flutter's Dart build hooks run `pkg-config` with a cleaned
environment that drops `PKG_CONFIG_PATH`, so a plain shell finds nothing and
the native assets build fails. Put a `pkg-config` wrapper first on `PATH`
that exports the path with every directory baked in, then execs the real
`pkg-config`. At run time, `LD_LIBRARY_PATH` must name the pinned libmpv and
libsecret, or the app loads whatever libmpv the system has and reports
`gpuNextRenderer: false`.

### The Linux integration test

`integration_test/linux_surface_test.dart` is the Linux counterpart of the
macOS file: HDR10, HLG, Dolby Vision 8.1 and profile 5 through the surface
with a PQ target (and `colormatrix=dolbyvision` for both DV clips), SDR left
untagged, text subtitles, closing mid-playback, a source switch, and the
escape hatch. It skips every case when the session is not eligible, and the
HDR cases when the output is not in HDR mode. It needs the fixtures above
plus `jf_1080p_dv_P5.mp4`, a profile 5 sample (the generator cannot make
one), in the same directory. From `player/`, in the build shell:

    flutter test integration_test/linux_surface_test.dart -d linux \
      --dart-define=MYDIA_HDR_FIXTURES=$HOME/mydia-hdr/fixtures

With `MYDIA_FORCE_SURFACE_FAIL=1` set it runs only the forced-failure case,
which checks the fallback and the record; without it that case skips.
`MYDIA_SURFACE_TEST_HOLD=<seconds>` holds each phase on screen for a capture,
and the test prints `[linux_surface_test] PHASE <name>` as each starts. A
headless Mutter (`mutter --headless --virtual-monitor 1920x1080`) with HDR
forced on through its D-Bus display config runs the whole file without
touching a real display. It is not part of CI.
