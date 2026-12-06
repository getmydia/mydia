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

/// The MpvSurface plugin behavior both platforms share.
final class MpvSurfacePluginCoreTests: MpvSurfaceTestCase {
  // MARK: attach

  func testAttachSetsWidFirstAndVidAutoLast() {
    let api = FakeMpvApi()
    let plugin = makePlugin(api: api)
    let view = makeView(plugin)
    let options = [["vo", "gpu-next"], ["gpu-api", "vulkan"], ["hwdec", "videotoolbox"]]

    let reply = call(plugin, "attach", attachArgs(options: options))

    XCTAssertNil(reply)
    XCTAssertEqual(
      api.writePairs,
      ["wid=\(view.mpvWid)", "vo=gpu-next", "gpu-api=vulkan", "hwdec=videotoolbox", "vid=auto"])
    XCTAssertEqual(view.attachedHandle, handle)
  }

  func testAttachNeverCallsMpvOnMainThread() {
    let api = FakeMpvApi(trackList: videoTracks, currentVo: [nil, "gpu-next"])
    let plugin = makePlugin(api: api)
    // The plugin holds host views weakly: the test keeps this one alive.
    let view = makeView(plugin)

    withExtendedLifetime(view) {
      XCTAssertNil(call(plugin, "attach", attachArgs(options: [["vo", "gpu-next"]])))
      call(plugin, "setOption", ["handle": handle, "name": "panscan", "value": "1.0"])
      call(plugin, "awaitVideoOutput", ["handle": handle])
      call(plugin, "detach", ["handle": handle])
    }

    XCTAssertFalse(api.calls.isEmpty)
    XCTAssertEqual(api.calls.filter(\.onMain), [])
  }

  func testAttachFailsWhenMpvRefusesWid() {
    let api = FakeMpvApi()
    api.refused = ["wid"]
    let plugin = makePlugin(api: api)
    let view = makeView(plugin)

    let reply = withExtendedLifetime(view) {
      call(plugin, "attach", attachArgs(options: [["vo", "gpu-next"]]))
    }

    XCTAssertEqual((reply as? FlutterError)?.code, "attach-failed")
  }

  func testAttachStillSucceedsWhenAnOptionIsRefused() {
    let api = FakeMpvApi()
    api.refused = ["dither"]
    let plugin = makePlugin(api: api)
    let view = makeView(plugin)

    let reply = withExtendedLifetime(view) {
      call(plugin, "attach", attachArgs(options: [["dither", "auto"]]))
    }

    XCTAssertNil(reply)
  }

  func testAttachToUnknownViewIsAnError() {
    let api = FakeMpvApi()
    let plugin = makePlugin(api: api)

    let reply = call(plugin, "attach", attachArgs(viewId: 99))

    XCTAssertEqual((reply as? FlutterError)?.code, "no-view")
    XCTAssertEqual(api.calls, [])
  }

  // MARK: awaitVideoOutput

  func testNoVideoTrackStartsImmediately() {
    let api = FakeMpvApi(trackList: audioOnly, currentVo: [nil])
    let clock = VirtualClock()
    let plugin = makePlugin(api: api, clock: clock)

    let reply = call(plugin, "awaitVideoOutput", ["handle": handle]) as? [String: Any]

    XCTAssertEqual(reply?["started"] as? Bool, true)
    XCTAssertEqual(reply?["failed"] as? Bool, false)
    XCTAssertEqual(api.currentVoReads, 0)
    XCTAssertEqual(clock.now, 0)
  }

  func testTrackListStillEmptyAtTheDeadlineTimesOut() {
    let api = FakeMpvApi(trackList: "[]", currentVo: [nil])
    let clock = VirtualClock()
    let plugin = makePlugin(api: api, clock: clock)

    let reply = call(plugin, "awaitVideoOutput", ["handle": handle]) as? [String: Any]

    XCTAssertEqual(reply?["started"] as? Bool, false)
    XCTAssertEqual(reply?["failed"] as? Bool, false)
    XCTAssertGreaterThanOrEqual(clock.now, 2.0)
  }

  func testUnreadableTrackListTimesOut() {
    let api = FakeMpvApi(trackList: nil, currentVo: [nil])
    let plugin = makePlugin(api: api)

    let reply = call(plugin, "awaitVideoOutput", ["handle": handle]) as? [String: Any]

    XCTAssertEqual(reply?["started"] as? Bool, false)
    XCTAssertEqual(reply?["failed"] as? Bool, false)
  }

  func testVideoTrackListedAfterTheCheckStartsIsStillChecked() {
    let api = FakeMpvApi(trackList: "[]", currentVo: [nil])
    let clock = VirtualClock()
    // mpv lists the tracks after the first poll, then rejects the output.
    let plugin = makePlugin(api: api, clock: clock) { d in
      clock.sleep(d)
      api.trackList = self.videoDeselected
    }

    let reply = call(plugin, "awaitVideoOutput", ["handle": handle]) as? [String: Any]

    XCTAssertEqual(reply?["started"] as? Bool, false)
    XCTAssertEqual(reply?["failed"] as? Bool, true)
  }

  func testAwaitVideoOutputReportsTrueOnceVoAppears() {
    let api = FakeMpvApi(trackList: videoTracks, currentVo: [nil, "", "gpu-next"])
    let plugin = makePlugin(api: api)

    let reply = call(plugin, "awaitVideoOutput", ["handle": handle]) as? [String: Any]

    XCTAssertEqual(reply?["started"] as? Bool, true)
    XCTAssertEqual(reply?["failed"] as? Bool, false)
    XCTAssertEqual(api.currentVoReads, 3)
  }

  func testAwaitVideoOutputTimesOutWithoutFailingWhileTrackStaysSelected() {
    let api = FakeMpvApi(trackList: videoTracks, currentVo: [nil])
    let clock = VirtualClock()
    let plugin = makePlugin(api: api, clock: clock)

    let reply = call(plugin, "awaitVideoOutput", ["handle": handle]) as? [String: Any]

    XCTAssertEqual(reply?["started"] as? Bool, false)
    XCTAssertEqual(reply?["failed"] as? Bool, false)
    XCTAssertGreaterThanOrEqual(clock.now, 2.0)
    XCTAssertLessThan(clock.now, 2.1)
  }

  func testAwaitVideoOutputFailsOnceMpvDeselectsTheVideoTrack() {
    let api = FakeMpvApi(trackList: videoTracks, currentVo: [nil])
    let clock = VirtualClock()
    // The track is selected for the first poll, then mpv rejects the output.
    let plugin = makePlugin(api: api, clock: clock) { d in
      clock.sleep(d)
      api.trackList = self.videoDeselected
    }

    let reply = call(plugin, "awaitVideoOutput", ["handle": handle]) as? [String: Any]

    XCTAssertEqual(reply?["started"] as? Bool, false)
    XCTAssertEqual(reply?["failed"] as? Bool, true)
    XCTAssertLessThan(clock.now, 0.1)
  }

  func testAwaitVideoOutputFailsWhenVidReadsNo() {
    let api = FakeMpvApi(trackList: videoTracks, currentVo: [nil])
    api.vid = "no"
    let clock = VirtualClock()
    let plugin = makePlugin(api: api, clock: clock)

    let reply = call(plugin, "awaitVideoOutput", ["handle": handle]) as? [String: Any]

    XCTAssertEqual(reply?["started"] as? Bool, false)
    XCTAssertEqual(reply?["failed"] as? Bool, true)
    XCTAssertEqual(clock.now, 0)
  }

  // MARK: detach

  func testDetachWaitsForCurrentVoToClear() {
    let api = FakeMpvApi(currentVo: ["gpu-next", "gpu-next", "gpu-next", ""])
    let plugin = makePlugin(api: api)
    let done = expectation(description: "detach")
    var readsAtReply = -1

    plugin.handle(FlutterMethodCall(methodName: "detach", arguments: ["handle": handle])) { _ in
      readsAtReply = api.currentVoReads
      done.fulfill()
    }
    wait(for: [done], timeout: 5)

    XCTAssertEqual(api.writePairs, ["vid=no"])
    XCTAssertEqual(readsAtReply, 4)
    XCTAssertFalse(logs.contains { $0.contains("timed out") })
  }

  func testDetachGivesUpAfterThreeSeconds() {
    let api = FakeMpvApi(currentVo: ["gpu-next"])
    let clock = VirtualClock()
    let plugin = makePlugin(api: api, clock: clock)

    call(plugin, "detach", ["handle": handle])
    // The log line is delivered with a main-queue hop of its own.
    let logged = expectation(description: "timeout logged")
    DispatchQueue.main.async { logged.fulfill() }
    wait(for: [logged], timeout: 1)

    XCTAssertGreaterThanOrEqual(clock.now, 3.0)
    XCTAssertLessThan(clock.now, 3.1)
    XCTAssertTrue(logs.contains { $0.contains("timed out") }, "\(logs)")
  }

  func testHostViewStaysRetainedWhenDetachTimesOut() {
    let api = FakeMpvApi(currentVo: ["gpu-next"])
    let plugin = makePlugin(api: api)

    weak var weakView: MpvHostView?
    autoreleasepool {
      let view = makeView(plugin)
      weakView = view
      XCTAssertNil(call(plugin, "attach", attachArgs()))
      call(plugin, "detach", ["handle": handle])
    }

    XCTAssertNotNil(weakView, "host view freed while mpv may still draw into it")
  }

  func testDetachQueuedBehindAttachWaitsForIt() {
    let api = FakeMpvApi(trackList: videoTracks, currentVo: [nil, nil, "gpu-next", ""])
    let gate = DispatchSemaphore(value: 0)
    let clock = VirtualClock()
    let firstSleep = expectation(description: "await is polling")
    var slept = false
    let plugin = makePlugin(api: api, clock: clock) { d in
      if !slept {
        slept = true
        firstSleep.fulfill()
        gate.wait()
      }
      clock.sleep(d)
    }
    let view = makeView(plugin)

    var order: [String] = []
    let attached = expectation(description: "attach")
    let awaited = expectation(description: "await")
    let detached = expectation(description: "detach")
    plugin.handle(FlutterMethodCall(methodName: "attach", arguments: attachArgs())) { reply in
      XCTAssertNil(reply, "attach failed")
      order.append("attach")
      attached.fulfill()
    }
    plugin.handle(FlutterMethodCall(methodName: "awaitVideoOutput", arguments: ["handle": handle])) {
      _ in
      order.append("await")
      awaited.fulfill()
    }
    wait(for: [firstSleep], timeout: 5)
    plugin.handle(FlutterMethodCall(methodName: "detach", arguments: ["handle": handle])) { _ in
      order.append("detach")
      detached.fulfill()
    }

    // Still polling: detach must not have reached mpv yet.
    XCTAssertFalse(api.writePairs.contains("vid=no"))
    gate.signal()
    wait(for: [attached, awaited, detached], timeout: 5)

    XCTAssertEqual(order, ["attach", "await", "detach"])
    let pairs = api.writePairs
    XCTAssertEqual(pairs.last, "vid=no")
    XCTAssertEqual(pairs.dropLast().last, "vid=auto")
    XCTAssertTrue(pairs.first?.hasPrefix("wid=") ?? false)
    withExtendedLifetime(view) {}
  }

  // MARK: host view lifecycle

  func testViewLeavingWindowDetaches() {
    let api = FakeMpvApi()
    let plugin = makePlugin(api: api)
    let view = makeView(plugin)
    call(plugin, "attach", attachArgs())

    leaveWindow(view)
    drain(plugin)

    XCTAssertEqual(api.writePairs.last, "vid=no")
    XCTAssertNil(view.attachedHandle)

    // A second removal does not detach twice.
    leaveWindow(view)
    drain(plugin)
    XCTAssertEqual(api.writePairs.filter { $0 == "vid=no" }.count, 1)
  }

  func testViewDoesNotDetachAgainAfterExplicitDetach() {
    let api = FakeMpvApi()
    let plugin = makePlugin(api: api)
    let view = makeView(plugin)
    let attachReply = call(plugin, "attach", attachArgs())
    XCTAssertNil(attachReply)
    XCTAssertEqual(view.attachedHandle, handle)
    call(plugin, "detach", ["handle": handle])

    leaveWindow(view)
    drain(plugin)

    XCTAssertEqual(api.writePairs.filter { $0 == "vid=no" }.count, 1)
  }

  func testStaleViewLeavingWindowDoesNotDetachNewerAttachment() {
    let api = FakeMpvApi()
    let plugin = makePlugin(api: api)
    let old = makeView(plugin, id: 7)
    let new = makeView(plugin, id: 8)
    call(plugin, "attach", attachArgs(viewId: 7))
    call(plugin, "attach", attachArgs(viewId: 8))

    leaveWindow(old)
    drain(plugin)

    XCTAssertFalse(api.writePairs.contains("vid=no"))
    XCTAssertNil(old.attachedHandle)
    XCTAssertEqual(new.attachedHandle, handle)
  }

  /// Sends a detach whose `current-vo` poll is held at its first sleep, drops
  /// the test's own reference to the host view, and checks the plugin keeps
  /// it alive until the detach completes.
  private func assertViewRetainedUntilDetachCompletes(
    viaLeaveWindow: Bool, file: StaticString = #filePath, line: UInt = #line
  ) {
    let api = FakeMpvApi(currentVo: ["gpu-next", ""])
    let gate = DispatchSemaphore(value: 0)
    let clock = VirtualClock()
    let polling = expectation(description: "detach is polling")
    var slept = false
    let plugin = makePlugin(api: api, clock: clock) { d in
      if !slept {
        slept = true
        polling.fulfill()
        gate.wait()
      }
      clock.sleep(d)
    }

    weak var weakView: MpvHostView?
    autoreleasepool {
      var view: MpvHostView? = makeView(plugin)
      weakView = view
      call(plugin, "attach", attachArgs())
      if viaLeaveWindow {
        if let view { leaveWindow(view) }
      } else {
        plugin.handle(FlutterMethodCall(methodName: "detach", arguments: ["handle": handle])) {
          _ in
        }
      }
      view = nil
    }
    wait(for: [polling], timeout: 5)
    XCTAssertNotNil(weakView, "host view freed while its detach was pending", file: file, line: line)

    gate.signal()
    drain(plugin)
    XCTAssertEqual(api.writePairs.last, "vid=no", file: file, line: line)
    XCTAssertNil(weakView, "host view still retained after its detach", file: file, line: line)
  }

  func testHostViewRetainedUntilExplicitDetachCompletes() {
    assertViewRetainedUntilDetachCompletes(viaLeaveWindow: false)
  }

  func testHostViewRetainedUntilLeaveWindowDetachCompletes() {
    assertViewRetainedUntilDetachCompletes(viaLeaveWindow: true)
  }

  // MARK: attach handoff

  /// Attaches `old` (id 7), then starts a replacing attach for `new` (id 8)
  /// and drops the test's last strong reference to `old` while that attach
  /// is in flight, so only the plugin can be keeping it alive. The plugin
  /// is returned so callers keep it alive through their assertions: a freed
  /// plugin would release `old` and make either outcome look like the other.
  private func replaceHost(refusingWid: Bool)
    -> (reply: Any?, weakOld: () -> MpvHostView?, new: MpvHostView, plugin: MpvSurfacePlugin)
  {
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
    return (reply, { weakOld }, new, plugin)
  }

  func testReplacedHostStaysRetainedWhenReplacementWidIsRefused() {
    let r = replaceHost(refusingWid: true)
    XCTAssertEqual((r.reply as? FlutterError)?.code, "attach-failed")
    XCTAssertNotNil(r.weakOld(), "replaced host freed although the new wid was refused")
    withExtendedLifetime((r.new, r.plugin)) {}
  }

  func testReplacedHostIsReleasedOnceReplacementWidSucceeds() {
    let r = replaceHost(refusingWid: false)
    XCTAssertNil(r.reply)
    XCTAssertNil(r.weakOld(), "replaced host still retained after the new wid landed")
    XCTAssertEqual(r.new.attachedHandle, handle)
    withExtendedLifetime(r.plugin) {}
  }

  // MARK: display headroom

  func testListenEmitsCurrentDisplayAndNoTimerRunsWithoutAttachment() {
    let h = makeDisplayHarness()

    XCTAssertEqual(h.events().count, 1)
    XCTAssertEqual(h.events().first?["edrHeadroom"] as? Double, 1.2)
    XCTAssertEqual(h.events().first?["screenName"] as? String, "Built-in Display")
    XCTAssertFalse(h.timer.running)
  }

  func testRefreshTimerEmitsOnlyWhenHeadroomOrScreenChanges() {
    let h = makeDisplayHarness()
    let view = makeView(h.plugin)
    defer { withExtendedLifetime(view) {} }
    XCTAssertNil(call(h.plugin, "attach", attachArgs()))
    XCTAssertTrue(h.timer.running)
    XCTAssertEqual(h.timer.interval, 1)

    h.timer.fire()
    XCTAssertEqual(h.events().count, 1, "unchanged headroom emitted")

    var info = h.info()
    info.edrHeadroom = 1.205
    h.setInfo(info)
    h.timer.fire()
    XCTAssertEqual(h.events().count, 1, "a move within tolerance emitted")

    info.edrHeadroom = 8
    h.setInfo(info)
    h.timer.fire()
    XCTAssertEqual(h.events().count, 2)
    XCTAssertEqual(h.events().last?["edrHeadroom"] as? Double, 8)

    h.timer.fire()
    XCTAssertEqual(h.events().count, 2, "the same new value emitted twice")

    info.screenName = "External Display"
    h.setInfo(info)
    h.timer.fire()
    XCTAssertEqual(h.events().count, 3)
    XCTAssertEqual(h.events().last?["screenName"] as? String, "External Display")
  }

  func testRefreshTimerStopsAfterLastDetach() {
    let h = makeDisplayHarness()
    let first = makeView(h.plugin, id: 7)
    let second = makeView(h.plugin, id: 8)
    defer { withExtendedLifetime(second) {} }
    XCTAssertNil(call(h.plugin, "attach", ["handle": 0x1000, "viewId": 7, "options": []]))
    XCTAssertNil(call(h.plugin, "attach", ["handle": 0x2000, "viewId": 8, "options": []]))
    XCTAssertEqual(h.timer.starts, 1)

    leaveWindow(first)
    XCTAssertTrue(h.timer.running, "stopped while a view was still attached")

    call(h.plugin, "detach", ["handle": 0x2000])
    XCTAssertFalse(h.timer.running)
    XCTAssertEqual(h.timer.stops, 1)

    // Reattaching starts it again.
    XCTAssertNil(call(h.plugin, "attach", ["handle": 0x2000, "viewId": 8, "options": []]))
    XCTAssertTrue(h.timer.running)
    XCTAssertEqual(h.timer.starts, 2)
  }
}
