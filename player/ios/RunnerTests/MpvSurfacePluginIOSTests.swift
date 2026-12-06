import Flutter
import QuartzCore
import UIKit
import XCTest

@testable import Runner

/// How the shared MpvSurface tests make and drive a plugin on iOS.
enum MpvSurfaceTestHost {
  static func makePlugin(
    api: MpvApi, queue: DispatchQueue, now: @escaping () -> TimeInterval,
    sleep: @escaping (TimeInterval) -> Void, pollInterval: TimeInterval,
    log: @escaping (String) -> Void,
    displayInfo: (() -> MpvSurfacePlugin.DisplayInfo?)? = nil,
    scheduleTimer: MpvSurfacePlugin.ScheduleTimer? = nil,
    beginBackgroundTask: MpvSurfacePlugin.BeginBackgroundTask? = nil,
    endBackgroundTask: MpvSurfacePlugin.EndBackgroundTask? = nil,
    isAppInBackground: (() -> Bool)? = nil
  ) -> MpvSurfacePlugin {
    MpvSurfacePlugin(
      api: api, queue: queue, now: now, sleep: sleep, pollInterval: pollInterval, log: log,
      displayInfo: displayInfo,
      scheduleTimer: scheduleTimer ?? MpvSurfacePlugin.mainRunLoopTimer,
      beginBackgroundTask: beginBackgroundTask ?? { _, _ in UIBackgroundTaskIdentifier(rawValue: 1) },
      endBackgroundTask: endBackgroundTask ?? { _ in },
      isAppInBackground: isAppInBackground ?? { false })
  }

  static func makeHostView(
    _ plugin: MpvSurfacePlugin, id: Int64, frame: CGRect = .zero
  ) -> MpvHostView {
    plugin.create(withFrame: frame, viewIdentifier: id, arguments: [:]).view() as! MpvHostView
  }

  static func leaveWindow(_ view: MpvHostView) {
    view.willMove(toWindow: nil)
  }
}

/// The iOS-only parts: backgrounding, and the Metal-backed host view.
final class MpvSurfacePluginIOSTests: MpvSurfaceTestCase {
  private func makeBackgroundPlugin(
    api: FakeMpvApi,
    clock: VirtualClock = VirtualClock(),
    beginBackgroundTask: MpvSurfacePlugin.BeginBackgroundTask? = nil,
    endBackgroundTask: MpvSurfacePlugin.EndBackgroundTask? = nil,
    isAppInBackground: (() -> Bool)? = nil
  ) -> MpvSurfacePlugin {
    MpvSurfaceTestHost.makePlugin(
      api: api,
      queue: DispatchQueue(label: "dev.mydia.mpv-surface.test"),
      now: { clock.now },
      sleep: { clock.sleep($0) },
      pollInterval: 0.05,
      log: { [weak self] line in DispatchQueue.main.async { self?.logs.append(line) } },
      beginBackgroundTask: beginBackgroundTask,
      endBackgroundTask: endBackgroundTask,
      isAppInBackground: isAppInBackground)
  }

  private func makeView(_ plugin: MpvSurfacePlugin, id: Int64 = 7, frame: CGRect) -> MpvHostView {
    MpvSurfaceTestHost.makeHostView(plugin, id: id, frame: frame)
  }

  func testWidIsTheMetalLayerNotTheView() {
    let view = makeView(makePlugin(api: FakeMpvApi()))
    let layer = String(Int(bitPattern: Unmanaged.passUnretained(view.metalLayer).toOpaque()))
    let viewPointer = String(Int(bitPattern: Unmanaged.passUnretained(view).toOpaque()))
    XCTAssertEqual(view.mpvWid, layer)
    XCTAssertNotEqual(view.mpvWid, viewPointer)
  }

  // MARK: backgrounding & foregrounding

  func testBackgroundSuspendsAndForegroundResumesAttachedHandlesInWindow() {
    let api = FakeMpvApi(currentVo: ["gpu-next", ""])
    var beganCount = 0
    var endedIds: [UIBackgroundTaskIdentifier] = []
    let expectedTaskId = UIBackgroundTaskIdentifier(rawValue: 42)
    let plugin = makeBackgroundPlugin(
      api: api,
      beginBackgroundTask: { _, _ in
        beganCount += 1
        return expectedTaskId
      },
      endBackgroundTask: { id in
        endedIds.append(id)
      })

    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 320, height: 240))
    let view = makeView(plugin, frame: window.bounds)
    window.addSubview(view)
    XCTAssertNotNil(view.window)
    XCTAssertNil(call(plugin, "attach", attachArgs()))

    plugin.handleDidEnterBackground()
    drain(plugin)

    XCTAssertEqual(beganCount, 1)
    XCTAssertEqual(endedIds, [expectedTaskId])
    XCTAssertEqual(api.writePairs.last, "vid=no")
    XCTAssertEqual(view.attachedHandle, handle)

    plugin.handleWillEnterForeground()
    drain(plugin)

    XCTAssertEqual(api.writePairs.last, "vid=auto")
    XCTAssertEqual(api.calls.filter(\.onMain), [])
    withExtendedLifetime(window) {}
  }

  func testForegroundDoesNotResumeHandleDetachedWhileBackgrounded() {
    let api = FakeMpvApi(currentVo: ["gpu-next", ""])
    let plugin = makePlugin(api: api)

    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 320, height: 240))
    let view = makeView(plugin, frame: window.bounds)
    window.addSubview(view)
    XCTAssertNil(call(plugin, "attach", attachArgs()))

    plugin.handleDidEnterBackground()
    drain(plugin)
    let writesBeforeDetach = api.writePairs.count

    call(plugin, "detach", ["handle": handle])
    let writesAfterDetach = api.writePairs.count
    XCTAssertGreaterThan(writesAfterDetach, writesBeforeDetach)

    plugin.handleWillEnterForeground()
    drain(plugin)

    XCTAssertEqual(api.writePairs.count, writesAfterDetach)
    XCTAssertEqual(api.writePairs.last, "vid=no")
    withExtendedLifetime(window) {}
  }

  func testForegroundDoesNotResumeHandleWithoutWindow() {
    let api = FakeMpvApi(currentVo: ["gpu-next", ""])
    let plugin = makePlugin(api: api)
    let view = makeView(plugin)
    XCTAssertNil(view.window)
    XCTAssertNil(call(plugin, "attach", attachArgs()))

    plugin.handleDidEnterBackground()
    drain(plugin)
    let writesAfterBackground = api.writePairs.count
    XCTAssertEqual(api.writePairs.last, "vid=no")

    plugin.handleWillEnterForeground()
    drain(plugin)

    XCTAssertEqual(api.writePairs.count, writesAfterBackground)
    withExtendedLifetime(view) {}
  }

  func testBackgroundWithNoAttachedHandlesDoesNotStartBackgroundTask() {
    let api = FakeMpvApi()
    var beganCount = 0
    let plugin = makeBackgroundPlugin(
      api: api,
      beginBackgroundTask: { _, _ in
        beganCount += 1
        return UIBackgroundTaskIdentifier(rawValue: 9)
      })

    plugin.handleDidEnterBackground()
    drain(plugin)

    XCTAssertEqual(beganCount, 0)
    XCTAssertTrue(api.calls.isEmpty)
  }

  func testAttachWhileInBackgroundDefersVidAutoUntilForegroundResume() {
    let api = FakeMpvApi()
    var appInBackground = true
    let plugin = makeBackgroundPlugin(api: api, isAppInBackground: { appInBackground })

    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 320, height: 240))
    let view = makeView(plugin, frame: window.bounds)
    window.addSubview(view)

    let reply = call(plugin, "attach", attachArgs(options: [["vo", "gpu-next"]]))
    XCTAssertNil(reply)
    XCTAssertEqual(view.attachedHandle, handle)
    XCTAssertFalse(
      api.writePairs.contains("vid=auto"),
      "attach in background must not start Metal output: \(api.writePairs)")
    XCTAssertTrue(api.writePairs.first?.hasPrefix("wid=") ?? false)
    XCTAssertTrue(api.writePairs.contains("vo=gpu-next"))

    appInBackground = false
    plugin.handleWillEnterForeground()
    drain(plugin)

    XCTAssertEqual(api.writePairs.last, "vid=auto")
    withExtendedLifetime(window) {}
  }

  func testAwaitVideoOutputWhileBackgroundSuspendedReturnsTimedOutNotFailed() {
    let api = FakeMpvApi(trackList: videoTracks, currentVo: ["gpu-next", ""])
    api.vid = "no"
    let clock = VirtualClock()
    let plugin = makePlugin(api: api, clock: clock)

    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 320, height: 240))
    let view = makeView(plugin, frame: window.bounds)
    window.addSubview(view)
    XCTAssertNil(call(plugin, "attach", attachArgs()))

    plugin.handleDidEnterBackground()

    let reply = call(plugin, "awaitVideoOutput", ["handle": handle]) as? [String: Any]
    XCTAssertEqual(reply?["started"] as? Bool, false)
    XCTAssertEqual(reply?["failed"] as? Bool, false)
    withExtendedLifetime(window) {}
  }

  func testHandleDidEnterBackgroundDrainsVidNoBeforeReturning() {
    let api = FakeMpvApi(currentVo: ["gpu-next", "gpu-next", ""])
    var endedIds: [UIBackgroundTaskIdentifier] = []
    let expectedTaskId = UIBackgroundTaskIdentifier(rawValue: 77)
    let plugin = makeBackgroundPlugin(
      api: api,
      beginBackgroundTask: { _, _ in expectedTaskId },
      endBackgroundTask: { endedIds.append($0) })

    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 320, height: 240))
    let view = makeView(plugin, frame: window.bounds)
    window.addSubview(view)
    XCTAssertNil(call(plugin, "attach", attachArgs()))

    plugin.handleDidEnterBackground()

    // Without calling drain(plugin), vid=no and current-vo polling must have
    // completed before handleDidEnterBackground returned to UIKit.
    XCTAssertEqual(api.writePairs.last, "vid=no")
    XCTAssertGreaterThanOrEqual(api.currentVoReads, 3)
    XCTAssertEqual(endedIds, [expectedTaskId])
    XCTAssertEqual(api.calls.filter(\.onMain), [])
    withExtendedLifetime(window) {}
  }

  func testResetCommittedEdrClearsCachedState() {
    let api = FakeMpvApi(currentVo: ["gpu-next", ""])
    let plugin = makePlugin(api: api)
    let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 320, height: 240))
    let view = makeView(plugin, frame: window.bounds)
    window.addSubview(view)
    XCTAssertNil(call(plugin, "attach", attachArgs()))

    view.commitEdrState()
    if #available(iOS 16.0, *) {
      XCTAssertNotNil(view.committedEdr)
    }

    view.resetCommittedEdr()
    XCTAssertNil(view.committedEdr)

    view.commitEdrState()
    if #available(iOS 16.0, *) {
      XCTAssertNotNil(view.committedEdr)
    }

    plugin.handleDidEnterBackground()
    XCTAssertNil(view.committedEdr)

    view.commitEdrState()
    if #available(iOS 16.0, *) {
      XCTAssertNotNil(view.committedEdr)
    }

    plugin.handleWillEnterForeground()
    XCTAssertNil(view.committedEdr)
    drain(plugin)
    withExtendedLifetime(window) {}
  }

  // MARK: MpvHostView layout & layer

  func testLayoutSubviewsUpdatesMetalLayerDrawableSizeUsingScreenScale() {
    let view = makeView(makePlugin(api: FakeMpvApi()), frame: CGRect(x: 0, y: 0, width: 200, height: 100))
    view.layoutSubviews()

    let expectedScale = view.window?.windowScene?.screen.nativeScale ?? UIScreen.main.nativeScale
    XCTAssertEqual(view.metalLayer.contentsScale, expectedScale)
    XCTAssertEqual(
      view.metalLayer.drawableSize,
      CGSize(width: (200 * expectedScale).rounded(), height: (100 * expectedScale).rounded()))

    view.frame = CGRect(x: 0, y: 0, width: 320, height: 180)
    view.layoutSubviews()
    XCTAssertEqual(
      view.metalLayer.drawableSize,
      CGSize(width: (320 * expectedScale).rounded(), height: (180 * expectedScale).rounded()))
  }

  func testHostViewIsMetalBackedBlackAndNonInteractive() {
    let view = makeView(makePlugin(api: FakeMpvApi()))
    XCTAssertTrue(view.layer is CAMetalLayer)
    XCTAssertFalse(view.isUserInteractionEnabled)
    XCTAssertEqual(view.backgroundColor, .black)
    XCTAssertTrue(view.metalLayer.isOpaque)
  }
}
