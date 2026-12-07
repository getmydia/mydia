# Player playback rules outside the video widget

## Why

A user on iOS 27.2.1, player 0.21.0, reported that the phone locks while a
video plays (log report `LOG-DPA3RT`). The report shows playback starting at
01:07:16 and the phone locking about 30 to 60 seconds later, the iOS auto-lock
interval, with no playback error. It also shows progress still advancing while
the phone was locked: playback carried on as audio with the picture off.

Since the Apple HDR output
(`design/specs/2026-11-17-player-apple-hdr-output-design.md`), iOS 16+ and
macOS play through `PlayerVideoSurface`, mpv's gpu-next output in a platform
view. The Windows HDR output
(`design/specs/2026-12-06-player-windows-hdr-output-design.md`, merged in
#1589) put Windows on the same path. On that path media_kit's `Video` widget is
never built, and `Video`'s state is where two playback rules live:

| `VideoState` rule | Texture path (`Video`) | Surface path (iOS 16+, macOS, Windows) |
| --- | --- | --- |
| Wakelock while `player.state.playing` (`wakelock: true` by default) | held | **never held**: the phone auto-locks, the Mac display sleeps, the Windows screensaver starts |
| Pause on `AppLifecycleState.paused` / `detached` (`pauseUponEnteringBackgroundMode: true` by default) | pauses | **keeps playing**; on iOS only the picture stops (`BackgroundSuspension` sets `vid=no`) |

Everything else `Video` does is already covered on the surface path: the black
fill and hidden first frame (native black view), fit (`panscan` from
`VideoScaling`), text subtitles and their padding (`MydiaSubtitleView`,
`SurfaceSubtitleLift`), and the chrome, which takes a `Player` and a
`SubtitleLift` rather than `VideoState`. Fullscreen is `FullscreenController`'s.

## Decision

The two rules are playback policy, not video output. They move out of the video
widgets into one object `PlayerScreen` owns per `Player`, and `Video` is told
not to apply them. Each rule then has one implementation that is in effect on
every output, and a new output cannot lose them by not building `Video`.

Backgrounding pauses on every output. Continuing as background audio would
need lock-screen Now Playing controls the player does not have.

### Rejected

- **Routing the surface through `Video`.** `Video` needs a `VideoController`,
  which puts media_kit's `vo=libmpv` output on the player; the surface exists
  to avoid it.
- **Patching the vendored `media_kit_video` to export the rules.** It is a
  pinned 2.0.1 whose only change is a Linux fix meant to retire upstream
  (`player/packages/media_kit_video/MYDIA_PATCHES.md`). A new public API would
  tie the app to the fork and have to be carried across every update.
- **Adding the wakelock to `PlayerVideoSurface` only.** It fixes the report but
  keeps two implementations of each rule, one per output, which is how this
  went missing.

## Design

### `PlaybackSessionPolicy` (`lib/core/player/playback_session_policy.dart`)

A plain class, one per `Player`, in the style of `FullscreenController`:

```dart
class PlaybackSessionPolicy {
  PlaybackSessionPolicy({
    required Player player,
    ScreenWakelockCounter? wakelock, // defaults to ScreenWakelockCounter.shared
  });

  void handleLifecycle(AppLifecycleState state); // fed by an AppLifecycleListener
  void dispose();
}
```

- **Wakelock.** Subscribes to `player.stream.playing` and reads
  `player.state.playing` at construction. Playing acquires, not playing
  releases, and `dispose` releases. `ScreenWakelockCounter`
  (`lib/core/player/screen_wakelock.dart`) is a process-wide count over
  `wakelock_plus`, with the toggle injectable so tests run without the plugin.
  Acquire and release are idempotent per policy, and the count makes a
  disposed policy unable to release a lock a newer policy holds; this matters
  because a superseded load and its replacement briefly overlap.
- **Background.** On `AppLifecycleState.paused` or `detached`, if the player is
  playing, it calls `player.pause()`. It never resumes on its own, the same as
  `Video`'s `resumeUponEnteringForegroundMode: false`. `inactive` and `hidden`
  do nothing: `inactive` fires for Control Center and incoming-call banners,
  and desktop minimize reports `hidden`, which `Video` also ignores.
  Playback that starts while the app is already in the background (a load
  that finishes after the phone locked, a retry, a source switch) has no
  transition left to pause on, so it is paused once its position first
  moves. Not at its first frame: a source switch waits for that advance before
  it lands, and would otherwise time out and end the new source's session.
  Returning before the advance cancels the pending pause. While a source
  switch is in flight (`PlayerScreen._switchingSource`, passed as
  `deferPause`) the pause waits for the first position event after the switch
  has landed, since the switch takes its own first position as the baseline.
  The same holds for a lock that arrives mid-switch: a playing replacement
  is paused once the switch has landed, not at once.
- **Logging.** `[Playback] wakelock on` and `[Playback] wakelock off`, and
  `[Playback] paused for background`, so a log report answers what this one
  could not.

`wakelock_plus` becomes a direct dependency in `player/pubspec.yaml` at the
version already in `pubspec.lock` through media_kit.

### `PlayerScreen`

- `_player` is written in four places today: on creation in
  `_openPlayerAndStart`, and cleared in `_bailIfPlayerSuperseded`, `dispose`
  and `_disposePlayerNow`. All four go through one `_setPlayer(Player?)`,
  which disposes the previous policy and creates the next, so a policy can
  never outlive its player or miss one.
- The texture path builds `Video(wakelock: false,
  pauseUponEnteringBackgroundMode: false, ...)`.
- Once per playback, after the output is resolved, it logs
  `[PlayerScreen] Video output: surface|texture (failedEarlier=...)`.

### Native code

Unchanged. iOS `BackgroundSuspension` still sets `vid=no` on
`didEnterBackground`: iOS kills an app that submits Metal work in the
background, and that notification can arrive before Dart sees `paused`. The
Dart pause is the playback rule; the native suspension is the GPU guard.

### Platforms

The policy runs wherever `PlayerScreen` does. Web keeps the same behavior it
has today through `Video` (`wakelock_plus` supports web, and browsers report
`hidden`, not `paused`, for a background tab). Android, Linux and pre-16 iOS
keep their behavior with the rules now coming from the policy. iOS 16+, macOS
and Windows gain both rules.

## Testing

- `test/core/player/playback_session_policy_test.dart`, with a fake `Player`
  stream, a `ScreenWakelockCounter` over a recording toggle, and
  lifecycle states fed to `handleLifecycle`:
  - the wakelock follows `playing` both ways, starting from either state;
  - `dispose` releases it and ignores later stream events;
  - a disposed policy does not release a newer policy's lock;
  - `paused` and `detached` pause a playing player once; `inactive` and
    `hidden` do not; a paused player is left alone; nothing resumes it.
- Player screen widget tests: the texture path builds `Video` with both flags
  off, and a surface-path playback (the existing `MpvSurface` fake) acquires
  the wakelock and releases it on exit.
- Manual: on an iPhone, play past the auto-lock interval and confirm the screen
  stays on; lock with the side button and confirm playback pauses. On Windows
  with HDR output, play past the screensaver timeout.

## Out of scope

Background audio and Now Playing controls, the stubbed `PipService`, and any
change to how either output draws.
