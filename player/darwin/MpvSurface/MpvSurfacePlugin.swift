#if os(iOS)
  import Flutter
  import UIKit
#elseif os(macOS)
  import Cocoa
  import FlutterMacOS
#endif

/// Hosts mpv's video output in a Flutter platform view (`UiKitView` on iOS,
/// `AppKitView` on macOS), and makes every mpv write that creates, changes or
/// destroys that output.
///
/// This file is compiled into both Runner targets. What UIKit and AppKit do
/// differently lives in `MpvSurfacePlugin+iOS.swift` and
/// `MpvSurfacePlugin+macOS.swift`, next to each platform's `MpvHostView`.
///
/// Every mpv call runs on one serial background queue, in arrival order, and
/// replies hop back to main, so mpv never blocks or deadlocks the UI thread.
///
/// Method channel `mydia/mpv-surface`:
/// - `attach({handle, viewId, options}) -> null`: sets `wid` to the host
///   view's `mpvWid`, each `[name, value]` option in order, then `vid=auto`.
///   An error (`attach-failed`) when mpv refuses `wid` or `vid`; a refused
///   option is only logged.
/// - `setOption({handle, name, value}) -> null`
/// - `awaitVideoOutput({handle}) -> {started, failed}`: polls for up to 2 s.
///   Once `track-list` lists a video track, until `current-vo` is set
///   (`started`) or mpv deselects the video track (`failed`). A list with
///   tracks but no video is `started` at once. Both false means it timed
///   out, which includes a track list still empty or unreadable at the end.
/// - `detach({handle}) -> null`: sets `vid=no` and waits up to 3 s for
///   `current-vo` to clear. If it does not, the host views stay retained
///   for good: mpv may still draw into them.
///
/// Event channel `mydia/mpv-surface/display`:
/// `{edrHeadroom, potentialHeadroom, screenName}` for the screen the video
/// is on, sent on listen, on the platform's screen notifications, and, while
/// any host view is attached, whenever a once-a-second re-read finds it
/// changed. The same tick re-commits each attached view's EDR layer state
/// from the main thread (`MpvHostView.commitEdrState`).
final class MpvSurfacePlugin: NSObject, FlutterPlatformViewFactory, FlutterStreamHandler {
  static let channelName = "mydia/mpv-surface"
  static let displayChannelName = "mydia/mpv-surface/display"
  static let viewType = "mydia/mpv-surface"
  static let queueLabel = "dev.mydia.mpv-surface"
  static let startTimeout: TimeInterval = 2
  static let detachTimeout: TimeInterval = 3
  static let defaultPollInterval: TimeInterval = 0.05
  static let displayRefreshInterval: TimeInterval = 1
  /// Headroom moves smaller than this are not worth an event.
  static let headroomTolerance = 0.01

  /// What the display event channel reports.
  struct DisplayInfo: Equatable {
    var edrHeadroom: Double
    var potentialHeadroom: Double
    var screenName: String

    func differs(from other: DisplayInfo) -> Bool {
      screenName != other.screenName
        || abs(edrHeadroom - other.edrHeadroom) > MpvSurfacePlugin.headroomTolerance
        || abs(potentialHeadroom - other.potentialHeadroom) > MpvSurfacePlugin.headroomTolerance
    }

    var event: [String: Any] {
      [
        "edrHeadroom": edrHeadroom, "potentialHeadroom": potentialHeadroom,
        "screenName": screenName,
      ]
    }
  }

  /// Starts a repeating main-thread timer and returns the function that
  /// stops it.
  typealias ScheduleTimer = (TimeInterval, @escaping () -> Void) -> () -> Void

  let api: MpvApi
  let queue: DispatchQueue
  private let now: () -> TimeInterval
  private let sleep: (TimeInterval) -> Void
  private let pollInterval: TimeInterval
  let log: (String) -> Void

  /// Host views by platform view id, held weakly: Flutter owns them.
  let views = NSMapTable<NSNumber, MpvHostView>.strongToWeakObjects()

  /// Host views kept alive until their detach clears the output, or until a
  /// replacing attach's `wid` lands, and for good when neither happens.
  /// Main thread only.
  private var pendingDetach: [UUID: [MpvHostView]] = [:]

  var methodChannel: FlutterMethodChannel?
  var displayChannel: FlutterEventChannel?
  private var displaySink: FlutterEventSink?
  var observers: [NSObjectProtocol] = []

  #if os(iOS)
    /// Which handles are suspended while the app is in the background.
    let suspension: BackgroundSuspension
  #elseif os(macOS)
    /// The window the video is shown in, whose screen is reported.
    weak var window: NSWindow?
    /// Flutter's view, where a host view returns keyboard focus it holds.
    weak var focusFallback: NSView?
  #endif

  /// Reads the display info; nil falls back to `currentScreenInfo()`.
  private let displayInfoOverride: (() -> DisplayInfo?)?
  private let scheduleTimer: ScheduleTimer
  /// Stops the headroom refresh timer; non-nil while it runs. Main only.
  private var stopDisplayRefresh: (() -> Void)?
  /// The last info sent, so the timer only sends changes. Main only.
  private var lastDisplayInfo: DisplayInfo?

  #if os(iOS)
    init(
      api: MpvApi = LiveMpvApi.shared,
      queue: DispatchQueue = DispatchQueue(label: MpvSurfacePlugin.queueLabel),
      now: @escaping () -> TimeInterval = { ProcessInfo.processInfo.systemUptime },
      sleep: @escaping (TimeInterval) -> Void = { Thread.sleep(forTimeInterval: $0) },
      pollInterval: TimeInterval = MpvSurfacePlugin.defaultPollInterval,
      log: @escaping (String) -> Void = { NSLog("MpvSurface: %@", $0) },
      displayInfo: (() -> DisplayInfo?)? = nil,
      scheduleTimer: @escaping ScheduleTimer = MpvSurfacePlugin.mainRunLoopTimer,
      beginBackgroundTask: @escaping BeginBackgroundTask = { name, handler in
        UIApplication.shared.beginBackgroundTask(withName: name, expirationHandler: handler)
      },
      endBackgroundTask: @escaping EndBackgroundTask = { taskId in
        UIApplication.shared.endBackgroundTask(taskId)
      },
      isAppInBackground: @escaping () -> Bool = {
        UIApplication.shared.applicationState == .background
      }
    ) {
      self.api = api
      self.queue = queue
      self.now = now
      self.sleep = sleep
      self.pollInterval = pollInterval
      self.log = log
      self.displayInfoOverride = displayInfo
      self.scheduleTimer = scheduleTimer
      self.suspension = BackgroundSuspension(
        beginBackgroundTask: beginBackgroundTask, endBackgroundTask: endBackgroundTask,
        isAppInBackground: isAppInBackground)
      super.init()
    }
  #elseif os(macOS)
    init(
      api: MpvApi = LiveMpvApi.shared,
      queue: DispatchQueue = DispatchQueue(label: MpvSurfacePlugin.queueLabel),
      now: @escaping () -> TimeInterval = { ProcessInfo.processInfo.systemUptime },
      sleep: @escaping (TimeInterval) -> Void = { Thread.sleep(forTimeInterval: $0) },
      pollInterval: TimeInterval = MpvSurfacePlugin.defaultPollInterval,
      log: @escaping (String) -> Void = { NSLog("MpvSurface: %@", $0) },
      displayInfo: (() -> DisplayInfo?)? = nil,
      scheduleTimer: @escaping ScheduleTimer = MpvSurfacePlugin.mainRunLoopTimer
    ) {
      self.api = api
      self.queue = queue
      self.now = now
      self.sleep = sleep
      self.pollInterval = pollInterval
      self.log = log
      self.displayInfoOverride = displayInfo
      self.scheduleTimer = scheduleTimer
      super.init()
    }
  #endif

  deinit {
    observers.forEach(NotificationCenter.default.removeObserver)
    stopDisplayRefresh?()
  }

  /// A `Timer` on the main run loop in common modes, so it keeps ticking
  /// during scroll tracking, modal transitions, an open menu or a window
  /// resize.
  static func mainRunLoopTimer(_ interval: TimeInterval, _ tick: @escaping () -> Void)
    -> () -> Void
  {
    let timer = Timer(timeInterval: interval, repeats: true) { _ in tick() }
    RunLoop.main.add(timer, forMode: .common)
    return { timer.invalidate() }
  }

  /// Wires both channels to `plugin`. Each platform's `register` calls this
  /// after registering the view factory.
  static func connectChannels(_ plugin: MpvSurfacePlugin, messenger: FlutterBinaryMessenger) {
    let methods = FlutterMethodChannel(name: channelName, binaryMessenger: messenger)
    methods.setMethodCallHandler { [weak plugin] call, result in
      guard let plugin else {
        result(FlutterMethodNotImplemented)
        return
      }
      plugin.handle(call, result: result)
    }
    plugin.methodChannel = methods

    let display = FlutterEventChannel(name: displayChannelName, binaryMessenger: messenger)
    display.setStreamHandler(plugin)
    plugin.displayChannel = display
  }

  /// The queue every mpv call runs on, for tests that need to drain it.
  var queueForTesting: DispatchQueue { queue }

  // MARK: Background suspension

  /// Whether the app is in the background now. Always false on macOS.
  /// Main only.
  private func isInBackgroundNow() -> Bool {
    #if os(iOS)
      return suspension.isInBackgroundNow()
    #else
      return false
    #endif
  }

  /// Whether `handleValue`'s output is suspended for the background. Always
  /// false on macOS. Any thread.
  private func isSuspended(_ handleValue: Int) -> Bool {
    #if os(iOS)
      return suspension.isSuspended(handleValue)
    #else
      return false
    #endif
  }

  // MARK: Method channel

  /// Runs on the main thread, where the platform channel delivers calls.
  func handle(_ call: FlutterMethodCall, result: @escaping FlutterResult) {
    let args = call.arguments as? [String: Any] ?? [:]
    guard let handleValue = (args["handle"] as? NSNumber)?.intValue,
      let handle = OpaquePointer(bitPattern: handleValue)
    else {
      result(FlutterError(code: "bad-args", message: "\(call.method): missing handle", details: nil))
      return
    }

    switch call.method {
    case "attach":
      guard let viewId = (args["viewId"] as? NSNumber)?.int64Value,
        let view = views.object(forKey: NSNumber(value: viewId))
      else {
        result(FlutterError(code: "no-view", message: "attach: unknown viewId", details: nil))
        return
      }
      guard let options = Self.parseOptions(args["options"]) else {
        result(FlutterError(code: "bad-args", message: "attach: bad options", details: nil))
        return
      }
      // Read on main, before the hop: the view and its layer belong to the
      // UI framework.
      let wid = view.mpvWid
      // The newest view is the sole owner of the handle. Flutter can build
      // the replacement platform view (route change, fullscreen rebuild)
      // before it disposes the old one, and the old one leaving its window
      // must not detach the output that now lives in the new one.
      //
      // Reattaching this view to a different handle simply overwrites
      // `attachedHandle`: the previous handle's output is the caller's to
      // detach first, and leaving the window only detaches the latest.
      //
      // A previous host for this handle stops detaching when it leaves, but
      // stays retained until the whole replacement attach succeeds (`wid`
      // and then `vid=auto`), or for good if either write fails, so mpv
      // cannot reach a freed view or layer in the handoff.
      let inBackground = isInBackgroundNow()
      let replacedHosts = forgetAttachment(handleValue).filter { $0 !== view }
      let handoffToken = UUID()
      if !replacedHosts.isEmpty { pendingDetach[handoffToken] = replacedHosts }
      view.attachedHandle = handleValue
      #if os(iOS)
        if inBackground { suspension.mark(handleValue) }
      #endif
      updateDisplayRefresh()
      attach(handle, wid: wid, options: options, startVideo: !inBackground) { [weak self] ok in
        if ok {
          self?.pendingDetach[handoffToken] = nil
          result(nil)
        } else {
          result(
            FlutterError(
              code: "attach-failed", message: "attach: mpv refused wid or vid", details: nil))
        }
      }

    case "setOption":
      guard let name = args["name"] as? String, let value = args["value"] as? String else {
        result(FlutterError(code: "bad-args", message: "setOption: name and value", details: nil))
        return
      }
      onQueue(reply: { result(nil) }) { _ = self.set(handle, name, value) }

    case "awaitVideoOutput":
      if isSuspended(handleValue) || isInBackgroundNow() {
        log("video output check skipped while backgrounded")
        result(VideoOutputStart.timedOut.reply)
        return
      }
      awaitVideoOutput(handle, handleValue: handleValue) { outcome in result(outcome.reply) }

    case "detach":
      let hosts = forgetAttachment(handleValue)
      detach(handle, keepingAlive: hosts) { result(nil) }

    default:
      result(FlutterMethodNotImplemented)
    }
  }

  private static func parseOptions(_ raw: Any?) -> [(String, String)]? {
    guard let raw else { return [] }
    guard let list = raw as? [Any] else { return nil }
    var options: [(String, String)] = []
    for entry in list {
      guard let pair = entry as? [Any], pair.count == 2,
        let name = pair[0] as? String, let value = pair[1] as? String
      else { return nil }
      options.append((name, value))
    }
    return options
  }

  // MARK: mpv operations (all on `queue`)

  /// Replies false when mpv refused `wid` or (when `startVideo` is true)
  /// `vid`: without either there is no output in the view. The caller's
  /// detach still clears what was set.
  private func attach(
    _ handle: OpaquePointer, wid: String, options: [(String, String)], startVideo: Bool,
    reply: @escaping (Bool) -> Void
  ) {
    queue.async {
      var ok = self.set(handle, "wid", wid)
      for (name, value) in options { self.set(handle, name, value) }
      if startVideo && !self.isSuspended(Int(bitPattern: handle)) {
        ok = self.set(handle, "vid", "auto") && ok
      }
      DispatchQueue.main.async { reply(ok) }
    }
  }

  /// How a start check ended.
  enum VideoOutputStart {
    /// `current-vo` is set, or there is no video to output.
    case started
    /// mpv deselected the video track, which is how it gives up on a video
    /// output that failed to initialize.
    case failed
    /// Neither within `startTimeout`: possibly just a slow start.
    case timedOut

    var reply: [String: Bool] { ["started": self == .started, "failed": self == .failed] }
  }

  private func awaitVideoOutput(
    _ handle: OpaquePointer, handleValue: Int, reply: @escaping (VideoOutputStart) -> Void
  ) {
    queue.async {
      var outcome = VideoOutputStart.timedOut
      let settled = self.poll(timeout: Self.startTimeout) {
        if self.isSuspended(handleValue) {
          outcome = .timedOut
          return true
        }
        // An empty or unreadable list says nothing yet: mpv may not have
        // listed the tracks. Only a list with tracks and no video is audio.
        guard let tracks = self.trackList(handle), !tracks.isEmpty else { return false }
        if !tracks.contains(where: { $0["type"] as? String == "video" }) {
          outcome = .started
          return true
        }
        if !(self.api.getString(handle, "current-vo") ?? "").isEmpty {
          outcome = .started
          return true
        }
        if self.videoDeselected(handle) {
          outcome = self.isSuspended(handleValue) ? .timedOut : .failed
          return true
        }
        return false
      }
      if !settled { outcome = .timedOut }
      switch outcome {
      case .started: break
      case .failed: self.log("mpv deselected the video track: the video output failed")
      case .timedOut: self.log("video output did not start within \(Self.startTimeout)s")
      }
      DispatchQueue.main.async { reply(outcome) }
    }
  }

  /// Replies whether `current-vo` cleared within `detachTimeout`.
  private func detach(_ handle: OpaquePointer, reply: @escaping (Bool) -> Void) {
    queue.async {
      self.set(handle, "vid", "no")
      let cleared = self.poll(timeout: Self.detachTimeout) {
        (self.api.getString(handle, "current-vo") ?? "").isEmpty
      }
      if !cleared {
        self.log("detach timed out after \(Self.detachTimeout)s waiting for current-vo to clear")
      }
      DispatchQueue.main.async { reply(cleared) }
    }
  }

  /// Detaches while holding `hosts` strongly until the detach completes.
  ///
  /// `wid` is an unretained pointer and `views` is weak, so without this
  /// Flutter could free a host view while mpv's output teardown is still
  /// queued (on macOS that teardown runs on main and removes mpv's subview
  /// from the `wid` view). When the output never went away, mpv may still
  /// reach the view or layer through `wid` (and does when the player is
  /// destroyed), so the hosts are kept for the life of the app: a leaked view
  /// is the safe failure.
  private func detach(
    _ handle: OpaquePointer, keepingAlive hosts: [MpvHostView], reply: @escaping () -> Void
  ) {
    let token = UUID()
    if !hosts.isEmpty { pendingDetach[token] = hosts }
    detach(handle) { cleared in
      if cleared {
        self.pendingDetach[token] = nil
      } else if !hosts.isEmpty {
        self.log("keeping \(hosts.count) host view(s) alive: the output may still use them")
      }
      reply()
    }
  }

  private func onQueue(reply: @escaping () -> Void, _ work: @escaping () -> Void) {
    queue.async {
      work()
      DispatchQueue.main.async(execute: reply)
    }
  }

  @discardableResult
  func set(_ handle: OpaquePointer, _ name: String, _ value: String) -> Bool {
    let code = api.setOption(handle, name, value)
    if code != 0 { log("set \(name)=\(value) failed: \(code)") }
    return code == 0
  }

  /// `track-list`; nil when it is unreadable.
  private func trackList(_ handle: OpaquePointer) -> [[String: Any]]? {
    guard let json = api.getString(handle, "track-list"),
      let data = json.data(using: .utf8)
    else { return nil }
    return (try? JSONSerialization.jsonObject(with: data)) as? [[String: Any]]
  }

  /// The video entries of `track-list`; empty when it is unreadable.
  private func videoTracks(_ handle: OpaquePointer) -> [[String: Any]] {
    (trackList(handle) ?? []).filter { $0["type"] as? String == "video" }
  }

  /// mpv's signal that the video output failed to initialize: it deselects
  /// the video track, so `vid` reads `no`, or the track is still listed but
  /// none is selected.
  private func videoDeselected(_ handle: OpaquePointer) -> Bool {
    if api.getString(handle, "vid") == "no" { return true }
    let video = videoTracks(handle)
    return !video.isEmpty && !video.contains { $0["selected"] as? Bool == true }
  }

  /// Checks `done` every `pollInterval` until it holds or `timeout` passes.
  func poll(timeout: TimeInterval, until done: () -> Bool) -> Bool {
    let deadline = now() + timeout
    while true {
      if done() { return true }
      if now() >= deadline { return false }
      sleep(pollInterval)
    }
  }

  // MARK: Host views

  /// Tracks a host view each platform's `create` made: a view that leaves
  /// its window while still attached detaches its handle.
  func adopt(_ view: MpvHostView, viewId: Int64) {
    view.onLeaveWindow = { [weak self, weak view] handleValue in
      guard let self, let handle = OpaquePointer(bitPattern: handleValue) else { return }
      let hosts = self.forgetAttachment(handleValue) + [view].compactMap { $0 }
      self.detach(handle, keepingAlive: hosts) {}
    }
    views.setObject(view, forKey: NSNumber(value: viewId))
  }

  /// The host views that currently hold an attachment. Main only.
  var attachedViews: [MpvHostView] {
    (views.objectEnumerator()?.allObjects ?? []).compactMap {
      guard let view = $0 as? MpvHostView, view.attachedHandle != nil else { return nil }
      return view
    }
  }

  /// Clears `handleValue` from every view that holds it, so no view starts
  /// a detach for it later, and returns those views. Ends any background
  /// suspension of the handle: whoever owns it next decides that afresh.
  @discardableResult
  private func forgetAttachment(_ handleValue: Int) -> [MpvHostView] {
    #if os(iOS)
      suspension.clear(handleValue)
    #endif
    var cleared: [MpvHostView] = []
    for case let view as MpvHostView in views.objectEnumerator()?.allObjects ?? []
    where view.attachedHandle == handleValue {
      view.attachedHandle = nil
      cleared.append(view)
    }
    updateDisplayRefresh()
    return cleared
  }

  // MARK: Display reporting

  private func currentDisplayInfo() -> DisplayInfo? {
    if let displayInfoOverride { return displayInfoOverride() }
    return currentScreenInfo()
  }

  /// Sends the current info. `onlyIfChanged` is the timer's path: it stays
  /// quiet unless the screen or a headroom moved past the tolerance.
  func reportDisplay(onlyIfChanged: Bool = false) {
    guard let sink = displaySink, let info = currentDisplayInfo() else { return }
    if onlyIfChanged, let last = lastDisplayInfo, !info.differs(from: last) { return }
    lastDisplayInfo = info
    sink(info.event)
  }

  /// Runs the refresh timer while any host view holds an attachment.
  private func updateDisplayRefresh() {
    let attached = !attachedViews.isEmpty
    if attached, stopDisplayRefresh == nil {
      stopDisplayRefresh = scheduleTimer(Self.displayRefreshInterval) { [weak self] in
        guard let self else { return }
        // An attached view Flutter freed without it leaving a window
        // (views is weak) stops the timer here instead of at a detach.
        self.updateDisplayRefresh()
        guard self.stopDisplayRefresh != nil else { return }
        // Before the report, so a headroom the commit raises is read next tick.
        for view in self.attachedViews { view.commitEdrState() }
        self.reportDisplay(onlyIfChanged: true)
      }
    } else if !attached, let stop = stopDisplayRefresh {
      stop()
      stopDisplayRefresh = nil
    }
  }

  func onListen(withArguments arguments: Any?, eventSink events: @escaping FlutterEventSink)
    -> FlutterError?
  {
    displaySink = events
    reportDisplay()
    return nil
  }

  func onCancel(withArguments arguments: Any?) -> FlutterError? {
    displaySink = nil
    lastDisplayInfo = nil
    return nil
  }
}
