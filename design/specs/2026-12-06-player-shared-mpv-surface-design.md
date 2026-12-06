# One MpvSurface plugin for iOS and macOS

## Why

The player hosts mpv's video output through a native plugin,
`MpvSurfacePlugin`, written twice: `player/ios/Runner/MpvSurface/` (698 lines
in the plugin, 120 in the host view) and `player/macos/Runner/MpvSurface/`
(495 and 113). The plugins differ by 411 diff lines, but most of that is
platform code laid over a common core: channel dispatch, every mpv call on the
serial queue, the video output poll, detach with host retention, the headroom
timer and the display event channel. `MpvApi.swift` is identical apart from
lock style. The tests are copied the same way: 915 and 744 lines, most tests
named the same in both.

The copies have already drifted. iOS keeps the host views it replaces on
`attach` alive until the new `wid` write succeeds, so mpv cannot reach a freed
layer during a handoff; macOS never got that fix. Only the macOS tests run in
CI (`Test / macOS native` in `.github/workflows/ci-player.yml`), so the iOS
copy's logic is exercised nowhere before a release build.

## Goal

- One copy of the platform-neutral plugin logic, compiled into both Runner
  targets, so a fix lands once.
- Platform files only where UIKit and AppKit really differ.
- macOS adopts the iOS attach handoff. No other runtime behavior changes on
  either platform.
- The shared core is built and tested on every PR for both platforms.

## Non-goals

- A Flutter plugin package or a Swift package. Both were considered: a plugin
  package (`sharedDarwinSource: true`) reworks both custom `register` call
  sites (`ios/Runner/AppDelegate.swift`, `macos/Runner/MainFlutterWindow.swift`)
  and moves the tests out of `RunnerTests`; a Swift package cannot import
  `Flutter`/`FlutterMacOS` cleanly and would force a channel-free core.
- Sharing `MpvHostView`. On iOS the `wid` is a `CAMetalLayer` the view owns;
  on macOS it is the `NSView`, mpv adds its own subview inside it, and the view
  handles hit-testing, focus return and an EDR commit over every Metal layer
  below it. Little of that overlaps.
- Changing any other plugin, or the Dart side of `mydia/mpv-surface`.

## Layout

```
player/darwin/MpvSurface/              shared, in both Runner targets
  MpvApi.swift                         unchanged API; `lock()`/`defer` (iOS copy):
                                       `NSLocking.withLock` needs iOS 16, the
                                       iOS target is 15.0
  MpvSurfacePlugin.swift               the core
player/darwin/RunnerTests/             shared, in both RunnerTests targets
  MpvSurfaceTestSupport.swift          FakeMpvApi, DisplayHarness, immediate timer
  MpvSurfacePluginCoreTests.swift      the common tests
player/ios/Runner/MpvSurface/
  MpvHostView.swift                    UIView backed by CAMetalLayer; MpvPlatformView
  MpvSurfacePlugin+iOS.swift           register, create, notifications, screen read,
                                       background enter and foreground
  BackgroundSuspension.swift           background state and the injected UIKit hooks
player/ios/RunnerTests/
  MpvSurfacePluginIOSTests.swift       iOS-only tests and makeHostView
player/macos/Runner/MpvSurface/
  MpvHostView.swift                    NSView: hit-testing, focus, multi-layer EDR
  MpvSurfacePlugin+macOS.swift         register, create, display observation, screen read
player/macos/RunnerTests/
  MpvSurfacePluginMacOSTests.swift     macOS-only tests and makeHostView
```

`player/darwin/` is new and holds only Swift shared by the two Apple Runner
targets.

## The core

`player/darwin/MpvSurface/MpvSurfacePlugin.swift` holds:

- the channel names, view type, timeouts and poll interval;
- `DisplayInfo` (with `differs`) and `VideoOutputStart`;
- `init` with the injectable `api`, `queue`, `now`, `sleep`, `pollInterval`,
  `log`, `displayInfo` and `scheduleTimer`;
- `mainRunLoopTimer`;
- `handle(_:result:)`, the method channel dispatch for `attach`, `setOption`,
  `awaitVideoOutput` and `detach`, with argument parsing;
- the mpv operations on `queue`: `attach`, `set`, `awaitVideoOutput`,
  `trackList`, `videoDeselected`, `poll`, `detach`;
- `views`, `pendingDetach`, `forgetAttachment`;
- the attach handoff that iOS has today: hosts replaced by a new attach are
  parked in `pendingDetach` under a token and released only once the new
  `wid` write succeeds; if it fails they stay for the life of the app;
- `FlutterStreamHandler` (`onListen`, `onCancel`), `reportDisplay`,
  `currentDisplayInfo`, `updateDisplayRefresh` and the per-tick
  `commitEdrState` of attached views;
- `createArgsCodec`.

### The contract with each platform

Each target defines its own `MpvHostView`, so the compiler checks this
contract per target. The core uses only:

- `attachedHandle: Int?`
- `onLeaveWindow: ((Int) -> Void)?`
- `window` (non-nil while in a window)
- `commitEdrState()`
- `mpvWid: String`, new: the decimal address mpv takes as `wid`. iOS returns
  its `metalLayer`'s address, macOS its own. It is read on main before the
  hop to `queue`, as today.

Each platform extension provides `currentScreenInfo() -> DisplayInfo?`.
`currentDisplayInfo()` returns the test override when set, otherwise
`currentScreenInfo()`.

### Conditional compilation

`#if os(iOS)` / `#if os(macOS)` in the core is limited to:

1. the imports (`Flutter` and `UIKit`, or `FlutterMacOS` and `Cocoa`);
2. stored properties one platform alone has: `suspension: BackgroundSuspension`
   on iOS; `window` and `focusFallback` on macOS (Swift extensions cannot add
   stored properties);
3. the iOS-only `init` parameters `beginBackgroundTask`, `endBackgroundTask`
   and `isAppInBackground`, passed through to `BackgroundSuspension`;
4. the background guards, each a single call into `suspension`: in the
   `attach` case (mark or clear suspended, `startVideo`), at the top of the
   `awaitVideoOutput` case and in its poll, in the `detach` case, and in the
   queue-side `attach`'s `vid=auto` condition.

There is no macOS stub of `BackgroundSuspension`. A no-op type that pretends
to suspend would mislead more than a visible `#if`.

Members the extensions need move from `private` to internal: `views`, `queue`,
`api`, `log`, `set`, `poll`, `detach`, `forgetAttachment`, `reportDisplay`,
`methodChannel`, `displayChannel`, `observers`. The module is the Runner app,
so nothing becomes visible outside it.

## Platform code

### iOS

- `BackgroundSuspension` owns the lock, `isInBackground`, the suspended
  handle set and the three injected UIKit hooks. It exposes
  `isInBackgroundNow()` (tracked state or `isAppInBackground()`),
  `isSuspended(_:)` (backgrounded or handle suspended), `mark(_:)`,
  `clear(_:)`, `setInBackground(_:)` and `takeAll()`. It is safe to call
  from main and from `queue`, as the current private helpers are.
- `MpvSurfacePlugin+iOS.swift`: `register(with:)`,
  `create(withFrame:viewIdentifier:arguments:)` returning `MpvPlatformView`,
  `observeSystemNotifications` (background, foreground, brightness, screen
  connect and disconnect), `currentScreenInfo` (the attached view's window
  scene screen, else `UIScreen.main`; EDR values on iOS 16+, 1.0 otherwise),
  `handleDidEnterBackground`, `handleWillEnterForeground`,
  `resetAttachedCommittedEdr` and `attachedHandles`.
- `MpvHostView.swift` gains `mpvWid`; otherwise unchanged.

### macOS

- `MpvSurfacePlugin+macOS.swift`: `register(with:window:flutterView:)`,
  `create(withViewIdentifier:arguments:)` (sets `focusFallback`),
  `observeDisplay(of:)` (window screen change, screen parameters change),
  `currentScreenInfo` (the window's screen, else `NSScreen.main`).
- `MpvHostView.swift` gains `mpvWid`; otherwise unchanged.

### Doc comments

The core's class comment describes the shared contract: both channels, the
serial queue, the handoff, host retention after a detach timeout. The
platform reasons move next to the code they explain: the macOS
`DispatchQueue.main.sync` deadlock and the unnotified headroom changes to
`+macOS`, the background drain to `+iOS` and `BackgroundSuspension`.

## Behavior change

macOS gains the attach handoff. When Flutter builds a replacement
`AppKitView` (route change, fullscreen rebuild) before disposing the old one,
the old host is now retained until the new `wid` write succeeds, instead of
being dropped from `views` at once. Retention only lengthens a view's life;
the worst case is a host kept alive slightly longer during a rebuild, or for
the life of the app when the new attach fails, which is the existing policy
for a detach that times out.

## Tests

- `MpvSurfacePluginCoreTests.swift`, in both RunnerTests targets: the tests
  common to both suites today. They differ only in how a host view is made,
  which a per-platform `makeHostView(plugin:id:)` in each platform test file
  absorbs. `testAttachSetsWidToMetalLayerFirstAndVidAutoLast` (iOS) and
  `testAttachSetsWidFirstAndVidAutoLast` (macOS) merge into one shared test
  asserting `wid == view.mpvWid`.
- Two new shared tests for the handoff: a replaced host stays retained when
  the replacement `wid` write fails, and is released when it succeeds.
- `MpvSurfacePluginIOSTests.swift` keeps the ten other iOS-only tests
  (backgrounding, foreground resume, the drain, Metal layer setup, drawable
  size, EDR reset).
- `MpvSurfacePluginMacOSTests.swift` keeps the seven other macOS-only tests
  (hit-testing, focus return, multi-layer EDR commits, host view setup).
- Each old `MpvSurfacePluginTests.swift` is removed.

## CI

- `Test / macOS native` is unchanged; it now builds and tests the shared core.
- New `Test / iOS native` job in `ci-player.yml`, mirroring the macOS one:
  same runner image and Xcode, Flutter prepares the iOS project and pods
  without building, then `xcodebuild test` runs `RunnerTests` on an iOS
  simulator destination. Not a required context, like everything in that
  workflow. Before this, nothing in PR CI compiled the iOS Runner; the
  release workflow was the first build.

## Xcode project wiring

In each `Runner.xcodeproj/project.pbxproj`:

- a `Shared` group under the Runner group with `path = ../../darwin/MpvSurface`
  (`sourceTree = "<group>"`), and one under RunnerTests with
  `path = ../../darwin/RunnerTests`;
- `PBXFileReference` and `PBXBuildFile` entries for the shared files in the
  Runner and RunnerTests Sources phases, and for the new platform files;
- the per-platform `MpvApi.swift` and `MpvSurfacePluginTests.swift` entries
  removed;
- new object IDs follow each project's existing hand-written prefix
  (`7AB0C0DE…` on iOS, `D1A0B000…` on macOS).

Flutter, CocoaPods and both Podfiles are untouched: `flutter build` drives
`xcodebuild`, which resolves the relative group paths.

## Verification

- Both CI jobs green.
- `plutil -lint` on both project files.
- On a Mac: `./dev player macos run` (playback, fullscreen toggle, clicks and
  arrow keys after clicking the video, HDR headroom on an XDR panel) and an
  iOS simulator run (play, background, foreground resume).

## Docs

`player/docs/playback.md` points at the per-platform paths; update it and add
where the code lives: the core in `player/darwin/MpvSurface/`, platform code
in each Runner, and `#if` only for the members listed above. Older specs and
plans under `design/` are historical and stay as written.
