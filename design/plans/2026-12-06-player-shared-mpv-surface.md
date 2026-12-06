# One MpvSurface plugin for iOS and macOS: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Compile one copy of the MpvSurface plugin core and its tests into both the iOS and macOS Runner targets, with platform code only where UIKit and AppKit differ.

**Architecture:** A new `player/darwin/` folder holds the shared Swift (`MpvSurface/` for the app, `RunnerTests/` for tests), referenced from both `Runner.xcodeproj` files by relative group path. Each Runner keeps its own `MpvHostView` and a `MpvSurfacePlugin+iOS` or `+macOS` extension; iOS background state moves into `BackgroundSuspension`. The work is ordered so every task ends green on both platforms: CI first, then shared tests, then the macOS behavior change under a failing test, then the core move as a pure refactor under the shared tests.

**Tech Stack:** Swift 5, XCTest, Flutter embedders (`Flutter` / `FlutterMacOS`), Xcode project files edited by hand, GitHub Actions.

**Spec:** `design/specs/2026-12-06-player-shared-mpv-surface-design.md`

## Global Constraints

- iOS deployment target is 15.0 (`IPHONEOS_DEPLOYMENT_TARGET`), macOS 14.0. Shared code must compile for both: no `NSLocking.withLock` (iOS 16+); use `lock.lock(); defer { lock.unlock() }`.
- `#if os(iOS)` / `#if os(macOS)` in the shared core only for: imports; stored properties one platform alone has (`suspension` on iOS; `window`, `focusFallback` on macOS); the three iOS-only `init` parameters; the background guards in `attach`, `awaitVideoOutput` (case and poll), `detach`, and the queue-side `vid=auto` condition. No macOS stub of `BackgroundSuspension`.
- The test modules differ: `@testable import Runner` on iOS, `@testable import Mydia_Player` on macOS. Shared test files select it with `#if os(iOS)`.
- New pbxproj object IDs continue each project's hand-written prefix: iOS from `7AB0C0DE0000000000000019` upward, macOS from `D1A0B000000000000000000A` upward. Never reuse an ID.
- Runtime behavior changes in exactly one place: macOS adopts the iOS attach handoff. Everything else is byte-for-byte the same behavior.
- No Swift toolchain on Linux. Every "run the tests" step means: push the branch, then `gh workflow run ci-player.yml --ref refactor/player-shared-mpv-surface`, then watch `Test / macOS native` and `Test / iOS native` (from Task 1 on) with Monitor (`gh run watch`). Alternatively run the same `xcodebuild test` commands on the Mac over Remote Control. Both jobs must pass.
- Commits: run `git` inside the devenv-loaded worktree, stage everything first, verify with `git show --stat`. No em dashes in prose or comments.

## Review Focus

1. **A replacement attach whose `wid` write fails on macOS.** The old host must stay alive (mpv may still draw into it), not be freed. Pinned by `testReplacedHostStaysRetainedWhenReplacementWidIsRefused` in Task 3.
2. **Fullscreen toggle and route change on macOS** build the new `AppKitView` before disposing the old one. The old view leaving its window must not detach the new attachment, and the old view must be released once the new `wid` lands. `testStaleViewLeavingWindowDoesNotDetachNewerAttachment` (existing, now shared) plus `testReplacedHostIsReleasedOnceReplacementWidSucceeds` (Task 3).
3. **iOS backgrounding during an attach** must still defer `vid=auto` and report `awaitVideoOutput` as timed out, not failed, after the move into `BackgroundSuspension`. The existing iOS tests `testAttachWhileInBackgroundDefersVidAutoUntilForegroundResume` and `testAwaitVideoOutputWhileBackgroundSuspendedReturnsTimedOutNotFailed` must pass unchanged in Task 4.
4. **Clicks and keys after clicking the video on macOS** (the hit-test and focus fix) must survive the host view staying platform-specific while gaining `mpvWid`. The macOS-only focus and hit-test tests stay in Task 2's platform file; manual check in Task 4.
5. **A stale build of the iOS project in CI** that silently skips the test bundle. The iOS job must fail when zero tests ran; Task 1 adds that check.

---

## File map

| Path | After this plan |
| --- | --- |
| `.github/workflows/ci-player.yml` | gains job `test-ios-native` |
| `player/darwin/MpvSurface/MpvApi.swift` | shared, from the iOS copy |
| `player/darwin/MpvSurface/MpvSurfacePlugin.swift` | shared core |
| `player/darwin/RunnerTests/MpvSurfaceTestSupport.swift` | `FakeMpvApi`, `VirtualClock`, `FakeTimer`, `MpvSurfaceTestCase` base class |
| `player/darwin/RunnerTests/MpvSurfacePluginCoreTests.swift` | the common tests plus the handoff tests |
| `player/ios/Runner/MpvSurface/MpvHostView.swift` | gains `mpvWid` |
| `player/ios/Runner/MpvSurface/MpvSurfacePlugin+iOS.swift` | new |
| `player/ios/Runner/MpvSurface/BackgroundSuspension.swift` | new |
| `player/ios/RunnerTests/MpvSurfacePluginIOSTests.swift` | iOS-only tests, `MpvSurfaceTestHost` |
| `player/macos/Runner/MpvSurface/MpvHostView.swift` | gains `mpvWid` |
| `player/macos/Runner/MpvSurface/MpvSurfacePlugin+macOS.swift` | new |
| `player/macos/RunnerTests/MpvSurfacePluginMacOSTests.swift` | macOS-only tests, `MpvSurfaceTestHost` |
| both `Runner.xcodeproj/project.pbxproj` | `Shared` groups and file entries |
| `player/docs/playback.md` | where the code lives |
| removed | both `MpvApi.swift` and `MpvSurfacePlugin.swift` under `*/Runner/MpvSurface/`, both `RunnerTests/MpvSurfacePluginTests.swift` |

---

### Task 1: `Test / iOS native` CI job

**Files:**
- Modify: `.github/workflows/ci-player.yml` (new job after `test-macos-native`, around line 300)

**Interfaces:**
- Produces: a job named `Test / iOS native` (id `test-ios-native`) that every later task uses for verification.

- [ ] **Step 1: Add the job.** Copy `test-macos-native` (checkout, Flutter setup, pub cache, `pub get`, `build_runner`), same `runs-on: xcode-27` and `timeout-minutes: 45`, with these differences:
  - Comment block: what it runs, that it is not a required context, and that before it nothing in PR CI compiled the iOS Runner.
  - Run step: `flutter build ios --debug --config-only --no-codesign`, then pick a simulator:
    ```bash
    udid=$(xcrun simctl list devices available -j \
      | jq -r '[.devices | to_entries[] | select(.key | test("iOS")) | .value[]
                | select(.name | startswith("iPhone"))][0].udid')
    test -n "$udid" && test "$udid" != null
    ```
    then `xcodebuild test -workspace ios/Runner.xcworkspace -scheme Runner -destination "id=$udid" -derivedDataPath "$PWD/build/ios" -resultBundlePath "$RUNNER_TEMP/RunnerTests-ios.xcresult" CODE_SIGNING_ALLOWED=NO COMPILER_INDEX_STORE_ENABLE=NO 2>&1 | tee "$RUNNER_TEMP/runner-tests-ios.log"` with `set -o pipefail`.
  - A step after it that fails the job when no test ran: `grep -Eq 'Executed [1-9][0-9]* tests' "$RUNNER_TEMP/runner-tests-ios.log"`.
  - On failure, upload the log and the `.xcresult` as `test-ios-native-logs` (no unified-log or crash-report collection: the simulator's are inside the result bundle).

- [ ] **Step 2: Run it on the unchanged code.** Push, `gh workflow run ci-player.yml --ref refactor/player-shared-mpv-surface`, watch.
  Expected: `Test / iOS native` passes with `Executed N tests` where N covers `MpvSurfacePluginTests`, `CloudKitPluginTests` and `RunnerTests`. `Test / macOS native` still passes.
  If an existing iOS test fails, that is a pre-existing defect the job has just exposed. Fix it in its own commit only when the fix is test-side and obvious; otherwise stop and report it with the log before going on, because every later task relies on this job being green.

- [ ] **Step 3: Commit**

```bash
git add .github/workflows/ci-player.yml
git commit -m "ci(player): run the iOS RunnerTests on a simulator"
```

---

### Task 2: Shared `MpvApi` and shared test scaffolding

Moves the files that are already identical, wires the `Shared` groups into both projects, and turns the two test files into one shared suite plus two platform files. No production behavior changes; the only production edit is `mpvWid`.

**Files:**
- Create: `player/darwin/MpvSurface/MpvApi.swift` (`git mv` from `player/ios/Runner/MpvSurface/MpvApi.swift`; delete the macOS copy)
- Create: `player/darwin/RunnerTests/MpvSurfaceTestSupport.swift`
- Create: `player/darwin/RunnerTests/MpvSurfacePluginCoreTests.swift`
- Create: `player/ios/RunnerTests/MpvSurfacePluginIOSTests.swift`
- Create: `player/macos/RunnerTests/MpvSurfacePluginMacOSTests.swift`
- Delete: `player/ios/RunnerTests/MpvSurfacePluginTests.swift`, `player/macos/RunnerTests/MpvSurfacePluginTests.swift`
- Modify: `player/ios/Runner/MpvSurface/MpvHostView.swift`, `player/macos/Runner/MpvSurface/MpvHostView.swift`, `player/ios/Runner/MpvSurface/MpvSurfacePlugin.swift:211` and the macOS one at its `wid` line
- Modify: `player/ios/Runner.xcodeproj/project.pbxproj`, `player/macos/Runner.xcodeproj/project.pbxproj`

**Interfaces:**
- Produces (app, both platforms): `MpvHostView.mpvWid: String`, the decimal `Int(bitPattern:)` of the address mpv takes as `wid`: `metalLayer` on iOS, `self` on macOS. Main thread only.
- Produces (tests, in `MpvSurfaceTestSupport.swift`): `FakeMpvApi`, `VirtualClock`, `FakeTimer` (moved as-is, locks rewritten to `lock()`/`defer`), and
  ```swift
  class MpvSurfaceTestCase: XCTestCase {
    let handle: Int                       // 0x1234
    let videoTracks, videoDeselected, audioOnly: String
    var logs: [String]
    func makePlugin(api: FakeMpvApi, clock: VirtualClock = VirtualClock(),
                    sleep: ((TimeInterval) -> Void)? = nil) -> MpvSurfacePlugin
    func makeView(_ plugin: MpvSurfacePlugin, id: Int64 = 7) -> MpvHostView
    func leaveWindow(_ view: MpvHostView)
    func drain(_ plugin: MpvSurfacePlugin, timeout: TimeInterval = 5)
    @discardableResult func call(_ plugin: MpvSurfacePlugin, _ method: String,
                                 _ args: [String: Any], timeout: TimeInterval = 5) -> Any?
    func attachArgs(handle: Int? = nil, viewId: Int64 = 7, options: [[String]] = []) -> [String: Any]
    func makeDisplayHarness() -> DisplayHarness
  }
  struct DisplayHarness { plugin, timer, info, setInfo, events }   // as today
  ```
  The three platform-dependent members delegate to a per-platform `enum MpvSurfaceTestHost` defined in each platform test file:
  ```swift
  enum MpvSurfaceTestHost {
    static func makePlugin(api: MpvApi, queue: DispatchQueue, now: @escaping () -> TimeInterval,
                           sleep: @escaping (TimeInterval) -> Void, pollInterval: TimeInterval,
                           log: @escaping (String) -> Void,
                           displayInfo: (() -> MpvSurfacePlugin.DisplayInfo?)? = nil,
                           scheduleTimer: MpvSurfacePlugin.ScheduleTimer? = nil) -> MpvSurfacePlugin
    static func makeHostView(_ plugin: MpvSurfacePlugin, id: Int64) -> MpvHostView
    static func leaveWindow(_ view: MpvHostView)   // willMove(toWindow: nil) / viewWillMove(toWindow: nil)
  }
  ```
  iOS's `makePlugin` passes `beginBackgroundTask: { _, _ in UIBackgroundTaskIdentifier(rawValue: 1) }`, `endBackgroundTask: { _ in }`, `isAppInBackground: { false }`. The iOS test class keeps its own `makePlugin` overload with the three hooks for its background tests.

- [ ] **Step 1: Move `MpvApi.swift`.** `git mv player/ios/Runner/MpvSurface/MpvApi.swift player/darwin/MpvSurface/MpvApi.swift`; `git rm player/macos/Runner/MpvSurface/MpvApi.swift`.

- [ ] **Step 2: Wire `player/darwin/MpvSurface` into both projects.** In each `project.pbxproj`:
  - a `PBXGroup` named `Shared` with `path = ../../darwin/MpvSurface; sourceTree = "<group>";` added to the Runner group's children (the Runner group's own `path = Runner`, so this resolves to `player/darwin/MpvSurface`);
  - repoint the existing `MpvApi.swift` `PBXFileReference` (iOS `7AB0C0DE0000000000000010`, macOS `D1A0B0000000000000000001`) by moving it from the `MpvSurface` group's children to the `Shared` group's children. Its build file stays in the Runner Sources phase (iOS `97C146EA1CF9000F007C117D`, macOS `33CC10E92044A3C60003C045`).

- [ ] **Step 3: Add `mpvWid`** to both host views and use it at the `wid` line in both `attach` cases, replacing the inline `Unmanaged.passUnretained(...)` expressions. Same value as today on each platform.

- [ ] **Step 4: Split the tests.**
  - `MpvSurfaceTestSupport.swift` and `MpvSurfacePluginCoreTests.swift` open with
    ```swift
    #if os(iOS)
    import Flutter
    import UIKit
    @testable import Runner
    #elseif os(macOS)
    import Cocoa
    import FlutterMacOS
    @testable import Mydia_Player
    #endif
    import QuartzCore
    import XCTest
    ```
  - `final class MpvSurfacePluginCoreTests: MpvSurfaceTestCase` holds every test whose name appears in both suites today (`comm -12` on the two sorted `func test` lists) plus `testAttachSetsWidFirstAndVidAutoLast`, which replaces the two platform variants and asserts the first write is `wid=\(view.mpvWid)` and the last is `vid=auto`. Where two same-named bodies differ beyond `makeView`, `leaveWindow` and lock style, keep every assertion from both.
  - `MpvSurfacePluginIOSTests: MpvSurfaceTestCase` keeps the iOS-only tests (background, foreground, drain, Metal layer, drawable size, EDR reset, host view setup) and `MpvSurfaceTestHost` for iOS. `MpvSurfacePluginMacOSTests: MpvSurfaceTestCase` keeps the macOS-only tests (EDR recommit, SDR layer, focus, click, host view setup, focus fallback) and `MpvSurfaceTestHost` for macOS.

- [ ] **Step 5: Wire the test files.** In each project: a `Shared` group under RunnerTests with `path = ../../darwin/RunnerTests`, new file references and build files for the two shared test files and the platform test file in the RunnerTests Sources phase (iOS `331C807D294A63A400263BE5`, macOS `331C80D1294CF70F00263BE5`), and the old `MpvSurfacePluginTests.swift` reference and build file removed (iOS `7AB0C0DE0000000000000017`/`18`, macOS `D1A0B0000000000000000007`/`08`). New IDs per Global Constraints.

- [ ] **Step 6: Run both native jobs.**
  Expected: both green, and each platform runs exactly as many MpvSurface tests as before the split (each loses its own `wid` variant and gains the shared one). Record both counts from Task 1's run first; a lower count means a test was dropped.

- [ ] **Step 7: Commit**

```bash
git add -A player/darwin player/ios player/macos
git commit -m "refactor(player): share MpvApi and the MpvSurface tests across iOS and macOS"
```

---

### Task 3: macOS adopts the iOS attach handoff

**Files:**
- Test: `player/darwin/RunnerTests/MpvSurfacePluginCoreTests.swift`
- Modify: `player/macos/Runner/MpvSurface/MpvSurfacePlugin.swift` (the `attach` case of `handle`)

**Interfaces:**
- Consumes: `MpvSurfaceTestCase` helpers and `FakeMpvApi.refused` from Task 2.

- [ ] **Step 1: Write the failing tests** in `MpvSurfacePluginCoreTests`:

```swift
/// Attaches `old` (id 7), then starts a replacing attach for `new` (id 8) and
/// drops the test's last strong reference to `old` while that attach is in
/// flight, so only the plugin can be keeping it alive.
private func replaceHost(refusingWid: Bool) -> (reply: Any?, weakOld: () -> MpvHostView?, new: MpvHostView) {
  let api = FakeMpvApi()
  let plugin = makePlugin(api: api)
  let new = makeView(plugin, id: 8)
  weak var weakOld: MpvHostView?
  let replied = expectation(description: "replacing attach")
  var reply: Any?
  autoreleasepool {
    var old: MpvHostView? = makeView(plugin, id: 7)
    weakOld = old
    call(plugin, "attach", attachArgs(viewId: 7))
    if refusingWid { api.refused = ["wid"] }
    plugin.handle(FlutterMethodCall(methodName: "attach", arguments: attachArgs(viewId: 8))) {
      reply = $0
      replied.fulfill()
    }
    old = nil
  }
  wait(for: [replied], timeout: 5)
  return (reply, { weakOld }, new)
}

func testReplacedHostStaysRetainedWhenReplacementWidIsRefused() {
  let r = replaceHost(refusingWid: true)
  XCTAssertEqual((r.reply as? FlutterError)?.code, "attach-failed")
  XCTAssertNotNil(r.weakOld(), "replaced host freed although the new wid was refused")
}

func testReplacedHostIsReleasedOnceReplacementWidSucceeds() {
  let r = replaceHost(refusingWid: false)
  XCTAssertNil(r.reply)
  XCTAssertNil(r.weakOld(), "replaced host still retained after the new wid landed")
  XCTAssertEqual(r.new.attachedHandle, handle)
}
```

- [ ] **Step 2: Run both native jobs.**
  Expected: iOS green (it parks the replaced host in `pendingDetach` synchronously, before the queue hop). macOS fails `testReplacedHostStaysRetainedWhenReplacementWidIsRefused` with "replaced host freed although the new wid was refused": `views` is weak and nothing else holds the old host. The released test passes on both; if it fails, something else retains the old view; find it before Step 3.

- [ ] **Step 3: Port the handoff.** In the macOS `attach` case, replace `forgetAttachment(handleValue)` and its comment paragraph with the iOS logic: `let replacedHosts = forgetAttachment(handleValue).filter { $0 !== view }`, park them under a fresh `UUID` in `pendingDetach` when non-empty, and clear that token in the reply's success branch. Carry the iOS comment explaining why (mpv must not touch a freed view during the handoff), adjusted to say "view" rather than "`CAMetalLayer`".

- [ ] **Step 4: Run both native jobs.** Expected: both green.

- [ ] **Step 5: Commit**

```bash
git add player/darwin/RunnerTests player/macos/Runner/MpvSurface/MpvSurfacePlugin.swift
git commit -m "fix(player): keep a replaced macOS host alive until the new wid lands"
```

---

### Task 4: One plugin core, platform extensions, docs

A pure refactor under the shared tests: after Task 3 the two plugins differ only in platform code, so the shared core is the common text and everything else moves to an extension.

**Files:**
- Create: `player/darwin/MpvSurface/MpvSurfacePlugin.swift` (`git mv` from the iOS copy, then cut down)
- Create: `player/ios/Runner/MpvSurface/MpvSurfacePlugin+iOS.swift`, `player/ios/Runner/MpvSurface/BackgroundSuspension.swift`
- Create: `player/macos/Runner/MpvSurface/MpvSurfacePlugin+macOS.swift`
- Delete: `player/macos/Runner/MpvSurface/MpvSurfacePlugin.swift`
- Modify: both `project.pbxproj`, `player/ios/RunnerTests/MpvSurfacePluginIOSTests.swift` (only if a test reached a now-moved private member), `player/docs/playback.md`

**Interfaces:**
- Consumes: `MpvHostView.mpvWid` (Task 2).
- Produces, iOS:
  ```swift
  final class BackgroundSuspension {
    init(beginBackgroundTask: @escaping MpvSurfacePlugin.BeginBackgroundTask,
         endBackgroundTask: @escaping MpvSurfacePlugin.EndBackgroundTask,
         isAppInBackground: @escaping () -> Bool)
    func setInBackground(_ value: Bool)
    func isInBackgroundNow() -> Bool          // tracked || isAppInBackground(); main only
    func isSuspended(_ handleValue: Int) -> Bool   // tracked || handle suspended; any thread
    func mark(_ handleValue: Int)
    func clear(_ handleValue: Int)
    func takeAll() -> Set<Int>
    let beginBackgroundTask: MpvSurfacePlugin.BeginBackgroundTask
    let endBackgroundTask: MpvSurfacePlugin.EndBackgroundTask
  }
  ```
  These replace `setInBackground`, `isCurrentlyInBackgroundOnMain`, `isHandleSuspendedOrInBackground`, `markBackgroundSuspended`, `clearBackgroundSuspended`, `takeAllBackgroundSuspended` and the `backgroundStateLock` fields one for one. The `BeginBackgroundTask`/`EndBackgroundTask` typealiases stay on `MpvSurfacePlugin` under `#if os(iOS)`, so existing test code naming them still compiles.
- Produces, both platforms: `func currentScreenInfo() -> DisplayInfo?` in each extension, called by the core's `currentDisplayInfo()` after the override.
- `register` and `create` keep today's exact per-platform signatures (`register(with:)` on iOS, `register(with:window:flutterView:)` on macOS) so `AppDelegate.swift:92` and `MainFlutterWindow.swift:97` are untouched.

- [ ] **Step 1: Build the core.** `git mv` the iOS plugin to `player/darwin/MpvSurface/MpvSurfacePlugin.swift` and `git rm` the macOS one. In the core keep exactly the members the spec lists under "The core"; apply the `#if` sections from Global Constraints. The class doc comment describes the shared contract; platform paragraphs move with their code. Members the extensions use become internal (`views`, `queue`, `api`, `log`, `set`, `poll`, `detach`, `forgetAttachment`, `reportDisplay`, `methodChannel`, `displayChannel`, `observers`).

- [ ] **Step 2: Write the extensions and `BackgroundSuspension`** with the moved code, unchanged in behavior. iOS: `register(with:)`, `create(withFrame:viewIdentifier:arguments:)`, `observeSystemNotifications`, `currentScreenInfo`, `handleDidEnterBackground`, `handleWillEnterForeground`, `resetAttachedCommittedEdr`, `attachedHandles`. macOS: `register(with:window:flutterView:)`, `create(withViewIdentifier:arguments:)`, `observeDisplay(of:)`, `currentScreenInfo`.

- [ ] **Step 3: Check the `#if` budget.** `grep -n '#if\|#elseif\|#else\|#endif' player/darwin/MpvSurface/MpvSurfacePlugin.swift` lists only the sections in Global Constraints. Each background guard is a single expression calling `suspension`.

- [ ] **Step 4: Update both projects.** Move the plugin's file reference into each `Shared` group (iOS `7AB0C0DE0000000000000014`); remove the macOS plugin's reference and build file (`D1A0B0000000000000000005`/`06`) and add the shared file's build file to the macOS Runner Sources phase; add references and Runner build files for the new platform files.

- [ ] **Step 5: Update `player/docs/playback.md`.** Replace the per-platform plugin paths and add a short "Where the code lives" paragraph: core in `player/darwin/MpvSurface/`, `MpvHostView` and the plugin extension in each Runner, shared tests in `player/darwin/RunnerTests/`, `#if` only for the members listed in the spec.

- [ ] **Step 6: Run both native jobs.** Expected: both green with the same test counts as after Task 3. No test file changed except, where unavoidable, an iOS test calling a renamed background helper.

- [ ] **Step 7: Manual check on the Mac** (Remote Control): `plutil -lint player/ios/Runner.xcodeproj/project.pbxproj player/macos/Runner.xcodeproj/project.pbxproj` reports OK; `./dev player macos run`: play a file, toggle fullscreen twice, click the video then use the arrow keys, play an HDR file on the XDR panel and check the headroom in stats rises above 1.2; iOS simulator: play, background, foreground, playback resumes with video.

- [ ] **Step 8: Commit**

```bash
git add -A player/darwin player/ios player/macos player/docs/playback.md
git commit -m "refactor(player): one MpvSurface plugin core for iOS and macOS"
```

- [ ] **Step 9: Check the result.** `git diff --stat origin/master...` touches only the paths in the file map plus the spec and this plan. `wc -l` of the core plus both extensions plus `BackgroundSuspension` is well under the old 1193 lines.
