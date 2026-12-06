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

// Shared by the iOS and macOS RunnerTests targets. Each platform test file
// defines `MpvSurfaceTestHost`, the few calls that differ between UIKit and
// AppKit.

final class FakeMpvApi: MpvApi {
  struct Call: Equatable {
    let op: String
    let name: String
    let value: String?
    let onMain: Bool
  }

  private let lock = NSLock()
  private var _calls: [Call] = []
  private var currentVo: [String?]
  private var _trackList: String?
  private var _vid: String?

  var trackList: String? {
    get {
      lock.lock()
      defer { lock.unlock() }
      return _trackList
    }
    set {
      lock.lock()
      defer { lock.unlock() }
      _trackList = newValue
    }
  }

  /// What `vid` reads; nil reads as unset.
  var vid: String? {
    get {
      lock.lock()
      defer { lock.unlock() }
      return _vid
    }
    set {
      lock.lock()
      defer { lock.unlock() }
      _vid = newValue
    }
  }

  /// `currentVo` is consumed one entry per `current-vo` read; the last entry
  /// repeats once the list is down to one.
  init(trackList: String? = nil, currentVo: [String?] = [nil]) {
    self._trackList = trackList
    self.currentVo = currentVo
  }

  var calls: [Call] {
    lock.lock()
    defer { lock.unlock() }
    return _calls
  }
  var writes: [Call] { calls.filter { $0.op == "set" } }
  var writePairs: [String] { writes.map { "\($0.name)=\($0.value ?? "")" } }
  var currentVoReads: Int { calls.filter { $0.op == "get" && $0.name == "current-vo" }.count }

  private var _refused: Set<String> = []
  /// Option names whose writes fail, as mpv does for one it rejects.
  var refused: Set<String> {
    get {
      lock.lock()
      defer { lock.unlock() }
      return _refused
    }
    set {
      lock.lock()
      defer { lock.unlock() }
      _refused = newValue
    }
  }

  func setOption(_ h: OpaquePointer, _ k: String, _ v: String) -> Int32 {
    lock.lock()
    defer { lock.unlock() }
    _calls.append(Call(op: "set", name: k, value: v, onMain: Thread.isMainThread))
    return _refused.contains(k) ? -1 : 0
  }

  func getString(_ h: OpaquePointer, _ k: String) -> String? {
    lock.lock()
    defer { lock.unlock() }
    _calls.append(Call(op: "get", name: k, value: nil, onMain: Thread.isMainThread))
    switch k {
    case "track-list": return _trackList
    case "vid": return _vid
    case "current-vo":
      return currentVo.count > 1 ? currentVo.removeFirst() : currentVo.first ?? nil
    default: return nil
    }
  }
}

/// A clock whose `sleep` advances time instead of blocking.
final class VirtualClock {
  private let lock = NSLock()
  private var t: TimeInterval = 0

  var now: TimeInterval {
    lock.lock()
    defer { lock.unlock() }
    return t
  }

  func sleep(_ d: TimeInterval) {
    lock.lock()
    defer { lock.unlock() }
    t += d
  }
}

/// A timer the test fires by hand.
final class FakeTimer {
  var interval: TimeInterval?
  var tick: (() -> Void)?
  var starts = 0
  var stops = 0
  var running: Bool { tick != nil }

  func schedule(_ interval: TimeInterval, _ tick: @escaping () -> Void) -> () -> Void {
    starts += 1
    self.interval = interval
    self.tick = tick
    return { [weak self] in
      self?.stops += 1
      self?.tick = nil
    }
  }

  func fire() { tick?() }
}

struct DisplayHarness {
  let plugin: MpvSurfacePlugin
  let timer: FakeTimer
  let info: () -> MpvSurfacePlugin.DisplayInfo
  let setInfo: (MpvSurfacePlugin.DisplayInfo) -> Void
  let events: () -> [[String: Any]]
}

/// Helpers every MpvSurface test case uses, on either platform.
class MpvSurfaceTestCase: XCTestCase {
  let handle = 0x1234
  let videoTracks =
    #"[{"id":1,"type":"video","selected":true},{"id":1,"type":"audio","selected":true}]"#
  /// What mpv leaves after it rejects the video output: the track is still
  /// listed, but deselected.
  let videoDeselected =
    #"[{"id":1,"type":"video","selected":false},{"id":1,"type":"audio","selected":true}]"#
  let audioOnly = #"[{"id":1,"type":"audio"}]"#

  var logs: [String] = []

  func makePlugin(
    api: FakeMpvApi, clock: VirtualClock = VirtualClock(),
    sleep: ((TimeInterval) -> Void)? = nil
  ) -> MpvSurfacePlugin {
    MpvSurfaceTestHost.makePlugin(
      api: api,
      queue: DispatchQueue(label: "dev.mydia.mpv-surface.test"),
      now: { clock.now },
      sleep: sleep ?? { clock.sleep($0) },
      pollInterval: 0.05,
      log: { [weak self] line in DispatchQueue.main.async { self?.logs.append(line) } })
  }

  func makeView(_ plugin: MpvSurfacePlugin, id: Int64 = 7) -> MpvHostView {
    MpvSurfaceTestHost.makeHostView(plugin, id: id)
  }

  /// What the platform calls when the view is about to leave its window.
  func leaveWindow(_ view: MpvHostView) {
    MpvSurfaceTestHost.leaveWindow(view)
  }

  func drain(_ plugin: MpvSurfacePlugin, timeout: TimeInterval = 5) {
    let drained = expectation(description: "drain")
    plugin.queueForTesting.async { DispatchQueue.main.async { drained.fulfill() } }
    wait(for: [drained], timeout: timeout)
  }

  /// Sends `method` through the plugin's channel handler and waits for the reply.
  @discardableResult
  func call(
    _ plugin: MpvSurfacePlugin, _ method: String, _ args: [String: Any],
    timeout: TimeInterval = 5
  ) -> Any? {
    let done = expectation(description: method)
    var reply: Any?
    plugin.handle(FlutterMethodCall(methodName: method, arguments: args)) { value in
      XCTAssertTrue(Thread.isMainThread, "\(method) replied off the main thread")
      reply = value
      done.fulfill()
    }
    wait(for: [done], timeout: timeout)
    return reply
  }

  func attachArgs(
    handle: Int? = nil, viewId: Int64 = 7, options: [[String]] = []
  ) -> [String: Any] {
    ["handle": handle ?? self.handle, "viewId": viewId, "options": options]
  }

  func makeDisplayHarness() -> DisplayHarness {
    let timer = FakeTimer()
    var info = MpvSurfacePlugin.DisplayInfo(
      edrHeadroom: 1.2, potentialHeadroom: 8, screenName: "Built-in Display")
    var events: [[String: Any]] = []
    let plugin = MpvSurfaceTestHost.makePlugin(
      api: FakeMpvApi(),
      queue: DispatchQueue(label: "dev.mydia.mpv-surface.test"),
      now: { 0 }, sleep: { _ in }, pollInterval: 0.05, log: { _ in },
      displayInfo: { info },
      scheduleTimer: timer.schedule)
    _ = plugin.onListen(withArguments: nil) { event in
      if let event = event as? [String: Any] { events.append(event) }
    }
    return DisplayHarness(
      plugin: plugin, timer: timer, info: { info }, setInfo: { info = $0 },
      events: { events })
  }
}
