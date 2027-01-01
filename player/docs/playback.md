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
moment: `direct` or `relay` over p2p, `http` otherwise, and nothing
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

### A decoder that does not open

mpv reports `Could not open codec.` for each decoder that refuses the stream,
then tries the next one and finally software. On a direct play or copy source
that first report is a fault, and the policy switches to a transcode rather
than decode in software. A transcode or a downloaded file has nothing better
to switch to, so the screen ignores the report (`decoderAttemptFailed`) and
lets mpv carry on. `Failed to initialize a decoder for codec '...'` follows
only when nothing opened, and that one shows the error page.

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
(60 s bound; time spent paused, per the screen's `isPaused`, does not count),
then ends the old session. Native opens the new media on the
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
HDR row showing the format and who tonemapped it. See "HDR video output: the surface path"
below.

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

## Touch gestures

`GestureControls` ignores a vertical swipe that starts in a strip along the top
or bottom edge (`GestureControls.edgeMargin`, or the system's gesture inset when
that is taller). The player runs in `immersiveSticky`, where Android also sends
the app the swipes that go home or open quick settings. The device-level flag
`swipe_gestures_enabled` (`swipeGesturesEnabledProvider`, on by default) turns
the volume and brightness swipes off; double-tap and pinch stay.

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

### An embedded text track shows before it is whole

Reading a whole text track out of a large file takes the server tens of
seconds. So while streaming, a picked embedded text track first shows a
window: the cues from 10 s before the position to 120 s after it, which the
HLS session serves as `subs_<index>.at_<seconds>.vtt` in a second or two.
`windowed_subtitle.dart` then fetches another window when the position nears
the end of this one or leaves it, and polls `subs_<index>.full.vtt` until the
whole track is ready. That one replaces the window and is cached for the rest
of the file. A preference applied at the start takes the same path as a pick.

- **The swap.** It is the same track to the viewer: no toast, the unsaved
  delay stays, and no preference is written. On native, each swap waits for
  the cue on screen to end (`subtitle_gap.dart`), because media_kit clears its
  text on a track change and mpv does not report the same text again. The wait
  has no limit, so a paused player keeps its window until playback goes on.
  The first window never waits, and in the browser no swap does.
- **Time.** A window's cues are in the file's own time with the stored offset
  applied, like the `subtitleContent` body, and go to the player unchanged.
  The position asked for is the real one (`_timeline.toReal`). That offset is
  read just before each request and kept with the body
  (`_bakedSubtitleOffsets`), so a delay saved while a body is on its way or
  waits for a cue to end is still added by mpv.
- **What ends it.** Another pick, "Off", a source switch, another file or
  leaving the player. After a source switch the restored choice starts again
  against the new session, unless the whole track was already cached.
- **The fallback.** When the session has no window (404 from an older server,
  or any other failure) or the player refuses it, the whole body is fetched
  with `subtitleContent` as before, and nothing polls. Direct play has no
  session and never asks for a window.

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

This describes a player location matched by a route pattern, where the State is
reused. The source player route (`/s/:sourceId/player/:itemId`) and the queue
player key their content by item instead, so there every advance builds a new
`PlayerScreen`. What has to outlive a screen is therefore held by a shared
session that the incoming screen joins before the outgoing one leaves:
`FullscreenSession` (fullscreen), `PlayerWindowSession` (window size) and
`PlayerPresentationLeaseController` (system bars, orientation).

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
media proxy hold.

Every await in the load path checks `_loadGeneration`, so a slow answer for a
file the viewer already moved past is dropped instead of landing on the new
one.


## HDR video output: the surface path

On macOS, iOS 16+, Windows, and Linux under the conditions below, every file
plays through mpv's `gpu-next` output on a native surface instead of
media_kit's texture, so HDR reaches the display as HDR. The surface itself
(the platform view or host window or Wayland subsurface, attach and detach,
colour targets, the EDR commit, display events, iOS backgrounding) is the
`media_kit_hdr` package's, from `github.com/getmydia/media_kit_hdr`. Its
README covers the API and the rules an app must follow, and its
`packages/media_kit_hdr/doc/` has one page per platform: `darwin.md`,
`windows.md` and `linux.md`. The HDR builds of libmpv come from the
`media_kit_hdr_libs_macos`, `media_kit_hdr_libs_ios` and
`media_kit_hdr_libs_windows` packages, each with its own README and license
notices. Android keeps `media_kit_libs_android_video`, and Linux links the
system libmpv through `media_kit_libs_linux`.

What stays in Mydia is the policy around it: which path a playback takes,
what a failure means, what the device profile claims, and what the stats
panel says.

### Screen wakelock and backgrounding, on either output

Keeping the screen on while playing and pausing when the app goes to the
background are the package's `PlaybackSessionPolicy`, one per `Player`.
`PlayerScreen` creates and disposes it in `_setPlayer`, the only writer of
`_player`, with `deferPause: () => _switchingSource`, so a background pause
waits until an in-flight source switch has landed. The screen keeps one
player across both outputs, so both widgets are built with the rules off
(`HdrVideo` and media_kit's `Video`, each with `wakelock: false` and
`pauseUponEnteringBackgroundMode: false`) and the screen's policy is the only
implementation. The wakelock is the package's process-wide
`ScreenWakelockCounter.shared`, so a superseded load releasing cannot turn the
screen off under its replacement. The log carries `[media_kit_hdr] wakelock
on`/`off`, `[media_kit_hdr] paused for background` and `[PlayerScreen] Video
output: ...`.

### Choosing the path

`PlayerVideoSurface` (`presentation/widgets/video_surface/`) stacks the
package's `HdrVideo`, `MydiaSubtitleView` (text subtitles) and the chrome. The
screen builds one `HdrVideoController` per player and no `VideoController` on
this path. On Windows and Linux the video shows through Flutter's view, so the
player route clears to `Colors.transparent` there.

`core/player/video_output.dart` decides the path for each playback, and the
device profile uses the same resolution, so the HDR formats the player claims
match the output that renders them (`surface_hdr_claims.dart`). On Linux the
answer depends on the package's `hdrSurfaceEligibility()`, read through
`surfaceEligibilityProvider` (`core/player/surface_eligibility.dart`), which
answers `HdrEligibility.unsupported` on every other platform without asking
the plugin. The surface claims `dolby_vision` ahead of `nativeHdrFormats` on
macOS, iOS 16+ and Windows (`windowsHdrFormats`), and on Linux under the
conditions in "Linux" below (`linuxHdrFormats`); the texture path claims
`nativeHdrFormats`, and `syncSurfaceProfileHdrFormats` keeps
`DeviceProfileHolder.instance` in sync (dropping `dolby_vision` and clearing
`FetchLog`) whenever the legacy output hatch is toggled or a surface failure
falls back to the texture path.

### The escape hatch and the automatic fallback

Settings, Diagnostics has "Use the legacy video output", stored under
`legacy_video_output` (bool, default false; a stored `legacy_mac_video_output`
is honored while the new key is absent). On, the next playback uses the
texture path and the stock media_kit behaviour; it is for a viewer whose video
looks wrong or does not start. The row under it says which output the next
playback is set to use, from the switch and any recorded failure. It is not
the renderer of a playback in progress: one that fell back only for itself
(below) still reads `gpu-next` there.

A failure that says this libmpv cannot run the surface records the running
app version under `mac_surface_failed_version`, a key that kept its macOS-era
name on every platform and is read through
`SettingsService.getSurfaceFailedVersion`. Later playbacks on that version go
straight to the texture path, the stats Why row says the HDR renderer could
not start, and Diagnostics shows "(fallback recorded)". An app update changes
the version, so the surface gets one more try. Every other failure falls back
to the texture for that playback only.

What records, by the package's answers:

- `HdrAttachResult.refused` records on Windows and Linux, where the next
  attach on this libmpv would be refused the same way, and falls back for
  this playback only on macOS and iOS (`surfaceAttachFailureRecords`).
- `HdrOutputStart.failed` (mpv accepted the options and never brought up the
  video output) records on macOS, iOS and Windows. On Linux it falls back for this
  playback only: the attach already built the gpu-next render context, so a
  deselected video track is almost always the file, and one bad file must not
  turn HDR off until the next update.
- `HdrAttachResult.unavailable`, `HdrOutputStart.timedOut` (not up after 2
  seconds), and a surface lost during the attach (`HdrAttachResult.lost`) or
  after a good start (`controller.lost`, Linux only) fall back for this
  playback only. A slow but healthy start never turns HDR off until the next
  update.
- An attach result that arrives after the screen replaced or disposed the
  controller is ignored: it records nothing and falls back nothing.

A fallback that records nothing still moves the device profile's HDR claim to
the texture's (`syncSurfaceProfileOutput`), so what this playback negotiates
next does not claim `dolby_vision` for an output that no longer renders it.
The next surface that starts moves the claim back.

#### Reading a fallback in a shared log

Every fallback logs `Surface did not start (<answer>, records=<bool>)`, where
the answer is the package's: `attach: unavailable`, `start: timedOut`,
`lost mid-playback`, and so on. `records` is the decision, written before the
version is stored.

mpv's own messages follow under the `[mpv]` tag
(`core/player/mpv_log_forwarder.dart`). A surface playback creates its
`Player` asking mpv for `v`, so the open, the demuxer and the video output
setup are visible. A texture playback asks for `warn`. mpv fixes the level
when the handle is created, so it cannot be raised for a playback already
running. Verbose and info lines are kept for the first 15 seconds of a
player, at most 600 of them, and warnings and errors for its whole life.
Read a `start: timedOut` against those lines. On iOS the surface has timed
out with mpv still downloading the file but never reporting tracks, so look
for where the open stops.

### Stats

The stats HDR row reads `HDR output, PQ, headroom Nx` on macOS and iOS when
mpv's target is PQ or HLG and the headroom is above 1, and `HDR display, pq,
3.0x` on Windows (`statsHdrOutputWindows`). Both add `RPU applied` when mpv
reports the `dolbyvision` color matrix. On Linux it reads `HDR output, PQ,
peak N nits` when the output is in HDR mode and the applied transfer is PQ,
and `tonemapped by player (libplacebo)` in SDR mode. The full panel (not
compact, not tv) also has a Color row, the source's `video-params` and the
output's `video-target-params` in mpv's own names (`bt.709, bt.1886 →
bt.709, bt.1886`, with a peak in nits on a PQ or HLG end). On Linux the render
API has no `video-target-params`, so the output side is the target the plugin
applied (`controller.appliedTarget()`), and an `auto` target names only the
source. The Display row shows the controller's `display` stream: the current
and potential headroom (`EDR headroom 9.7x of 16.0x`) on macOS, iOS and
Windows, the output description or SDR on Linux. Both rows go into the copied
stats.

### macOS keeps Dart off the main thread

`macos/Runner/Info.plist` sets `FLTEnableMergedPlatformUIThread` to false.
Flutter 3.47 runs Dart on the macOS main thread by default
(`FlutterEngine.mm`, `mergedPlatformUIThread = YES` unless that key says
otherwise), and media_kit calls libmpv synchronously from Dart. mpv's mac
video output, used by the HDR surface, does `DispatchQueue.main.sync` while
it is created and destroyed, so a media_kit call waiting on mpv's core from
the main thread while the output waits on the main thread deadlocks. With the
threads apart, the main thread stays free for mpv. Flutter logs a deprecation
warning for the key at startup; if a release removes it, the surface needs
another answer before upgrading. The same rule is why `mpv_terminate_destroy`,
which media_kit calls from Dart a few seconds after `player.dispose()`, is
safe: Dart is off main, and the controller's detach has already destroyed the
output.

The window has to work around the same choice. window_manager 0.7's
nativeapi calls AppKit synchronously on whatever thread calls it, and from
Dart's thread it cannot even find the window: `getCurrent()` returns nothing.
So on macOS every window call and window event goes through
`macos/Runner/WindowPlugin.swift` on `dev.mydia.player/window`, whose handlers
run on the main thread (`lib/core/window/mac_window_channel.dart`,
`nativeWindowController()`). Windows and Linux still use nativeapi. A new
window operation needs a method there too; one that only goes through
nativeapi silently does nothing on macOS.

### Linux

On a Wayland session whose compositor speaks `wp_color_management_v1`, with
10-bit EGL and a libmpv whose render API accepts `gpu-next`, the player takes
the surface. X11, a compositor without colour management, or no 10-bit EGL
config leaves the texture path. For an HDR source the stats Why row names the
missing colour management; the other two have no row. The package's
`doc/linux.md` covers the subsurface, colour tagging, geometry and the
requirements; its README names the eligibility log line that is the quickest
check of a packaged build.

The plugin makes the `FlView` background transparent while a surface is live
and restores black after a detach. `my_application.cc` sets it transparent at
startup for the window's rounded corners, which the restore does not know
about (GTK has no getter for it).

The Flatpak and AppImage build mpv at the commit pinned in the Flatpak
manifest (`flatpak/dev.mydia.player.yml`), which `appimage/pins.sh` reads
(client API 2.7). No mpv release yet has the render API the surface needs.
With an older libmpv, eligibility answers `rendererUnavailable`, which keeps
the texture path and the narrower claim.

On the surface, with `gpuNextRenderer` true, Linux claims `dolby_vision`,
`hdr10+`, `hdr10` and `hlg`. The claim does not depend on the output's HDR
mode, since an SDR output gets a tonemapped picture rather than the wrong
one. The texture claims `hdr10+`, `hdr10` and `hlg` even on a gpu-next
libmpv. media_kit creates its render context without
`MPV_RENDER_PARAM_RENDERER`, so mpv tries `gpu-next` first and falls back to
`gpu`, which ignores the RPU, only when `gpu-next` is unavailable. Nobody has
verified that the RPU survives media_kit's texture, so it claims none. The
claim follows the output path like macOS's, so the legacy switch or a
recorded failure drops `dolby_vision`. The claim is gated on
`linuxDolbyVisionVerified` (`lib/core/player/hdr_claims.dart`), set after the
Dolby Vision 8.1 and profile 5 cases passed on real hardware and the
Flatpak's libmpv reported `gpu-next` and a `dolbyvision` matrix.

To drive the fallback by hand, start a debug build with
`MEDIA_KIT_HDR_FORCE_ATTACH_FAIL=1` in the environment. Every attach then
fails before anything is created, the screen falls back to the texture, and
the failure is recorded for the running version. The switch is compiled out
of release builds, so the Flatpak and AppImage ignore it.

#### Building on a NixOS host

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
libsecret, or the app loads whatever libmpv the system has and eligibility
answers `rendererUnavailable`.

### The integration tests

The surface's own mechanics are tested in the package's repository. The files
here drive the real `PlayerScreen`, a real `Player`, the plugin and the
shipped libmpv against local clips, so they test Mydia's policy end to end.

`integration_test/mac_surface_test.dart` covers HDR10 through `gpu-next` with
a PQ target, SDR, fill, text subtitles, fullscreen, closing mid-playback, a
source switch, ten open-and-close cycles, and the escape hatch. It runs on a
Mac only and is not part of CI: the `Test / macOS native` job's hosted
virtual machine has only Apple's paravirtual GPU, where both video outputs
kill the app, so the file detects that GPU and skips every case. That job
runs `RunnerTests` (the window plugin) through `xcodebuild test`, and `Test /
iOS native` runs the iOS `RunnerTests` the same way on a simulator. Linux
playback is the only real playback CI covers (`testing.md`, "The playback
E2E"). Prepare all the fixtures first: the generator writes every clip but
`sdr_subs.mkv`, which the second step muxes (through `nix shell
nixpkgs#ffmpeg-full` when no local ffmpeg exists, as the generator does):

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

`integration_test/windows_surface_test.dart` is the Windows counterpart,
through the host window. `integration_test/windows_libmpv_test.dart` checks
the bundled libmpv's version and that it accepts `vo=gpu-next`, without
opening media. Unlike the macOS file, both run in CI: the
`test-windows-native` job in `.github/workflows/ci-player.yml` runs them on a
hosted runner (no GPU, so d3d11 is WARP and the display is SDR), uploads the
mpv logs and, from `tool/capture_screen.ps1`, screen captures of the composed
desktop that show whether the transparent Flutter window sits over the host
window. A manual (`workflow_dispatch`) run also builds the surface test as a
standalone profile app, the `windows-surface-test-app` artifact, for a
machine with Windows HDR on: it reads clips from `C:/mydia-hdr/fixtures`
and writes mpv logs to `C:/mydia-hdr/logs`; run `mydia-player.exe` from a
console to see the results. HDR output itself is only checked there and on
the maintainer's hardware.

`integration_test/linux_surface_test.dart` covers HDR10, HLG, Dolby Vision
8.1 and profile 5 through the surface with a PQ target (and
`colormatrix=dolbyvision` for both DV clips), SDR left untagged, text
subtitles, closing mid-playback, a source switch, and the escape hatch. It
skips every case when the session is not eligible, and the HDR cases when
the output is not in HDR mode. It needs the fixtures above plus
`jf_1080p_dv_P5.mp4`, a profile 5 sample (the generator cannot make one), in
the same directory. From `player/`, in the build shell:

    flutter test integration_test/linux_surface_test.dart -d linux \
      --dart-define=MYDIA_HDR_FIXTURES=$HOME/mydia-hdr/fixtures

With `MEDIA_KIT_HDR_FORCE_ATTACH_FAIL=1` set it runs only the forced-failure
case, which checks the fallback and the record; without it that case skips.
`MYDIA_SURFACE_TEST_HOLD=<seconds>` holds each phase on screen for a capture,
and the test prints `[linux_surface_test] PHASE <name>` as each starts. A
headless Mutter (`mutter --headless --virtual-monitor 1920x1080`) with HDR
forced on through its D-Bus display config runs the whole file without
touching a real display. It is not part of CI.
