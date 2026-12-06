import Flutter
import UIKit

/// The iOS side of `MpvSurfacePlugin`: registration, `UiKitView` creation,
/// the active screen's headroom, and suspending video output while the app
/// is in the background.
extension MpvSurfacePlugin {
  /// Registers the view factory and both channels. The caller holds the
  /// returned plugin; the channels only hold it through their handlers.
  static func register(with registrar: FlutterPluginRegistrar) -> MpvSurfacePlugin {
    let plugin = MpvSurfacePlugin()
    registrar.register(plugin, withId: viewType)
    connectChannels(plugin, messenger: registrar.messenger())
    plugin.observeSystemNotifications()
    return plugin
  }

  func create(
    withFrame frame: CGRect,
    viewIdentifier viewId: Int64,
    arguments args: Any?
  ) -> FlutterPlatformView {
    let view = MpvHostView(frame: frame)
    adopt(view, viewId: viewId)
    return MpvPlatformView(hostView: view)
  }

  @objc func createArgsCodec() -> FlutterMessageCodec & NSObjectProtocol {
    FlutterStandardMessageCodec.sharedInstance()
  }

  // MARK: Display

  private func observeSystemNotifications() {
    let center = NotificationCenter.default
    observers.append(
      center.addObserver(
        forName: UIApplication.didEnterBackgroundNotification, object: nil, queue: .main
      ) { [weak self] _ in self?.handleDidEnterBackground() })
    observers.append(
      center.addObserver(
        forName: UIApplication.willEnterForegroundNotification, object: nil, queue: .main
      ) { [weak self] _ in self?.handleWillEnterForeground() })
    observers.append(
      center.addObserver(
        forName: UIScreen.brightnessDidChangeNotification, object: nil, queue: .main
      ) { [weak self] _ in self?.reportDisplay(onlyIfChanged: true) })
    observers.append(
      center.addObserver(
        forName: UIScreen.didConnectNotification, object: nil, queue: .main
      ) { [weak self] _ in self?.reportDisplay() })
    observers.append(
      center.addObserver(
        forName: UIScreen.didDisconnectNotification, object: nil, queue: .main
      ) { [weak self] _ in self?.reportDisplay() })
  }

  /// The screen an attached host view is on, else the main screen. EDR
  /// headroom needs iOS 16; before that both read 1.
  func currentScreenInfo() -> DisplayInfo? {
    let attachedScreen = attachedViews.compactMap { $0.window?.windowScene?.screen }.first
    let screen = attachedScreen ?? UIScreen.main
    let screenName = screen === UIScreen.main ? "Built-in Display" : "External Display"
    if #available(iOS 16.0, *) {
      return DisplayInfo(
        edrHeadroom: Double(screen.currentEDRHeadroom),
        potentialHeadroom: Double(screen.potentialEDRHeadroom),
        screenName: screenName)
    }
    return DisplayInfo(edrHeadroom: 1.0, potentialHeadroom: 1.0, screenName: screenName)
  }

  // MARK: Backgrounding & foregrounding

  /// Suspends every attached mpv video output when the app enters the
  /// background so Metal rendering stops before iOS terminates background GPU
  /// work. Waits up to `detachTimeout` for `vid=no` to drain off-main before
  /// returning to UIKit so iOS does not revoke GPU submission mid-drain.
  /// Runs on the main thread.
  func handleDidEnterBackground() {
    suspension.setInBackground(true)
    resetAttachedCommittedEdr()

    let attached = attachedHandles()
    guard !attached.isEmpty else { return }

    for handleValue in attached {
      suspension.mark(handleValue)
    }

    let endTask = suspension.endBackgroundTask
    var taskId: UIBackgroundTaskIdentifier = .invalid
    let finishTask: () -> Void = {
      guard taskId != .invalid else { return }
      let id = taskId
      taskId = .invalid
      endTask(id)
    }

    taskId = suspension.beginBackgroundTask("dev.mydia.mpv-surface.background-detach") {
      if Thread.isMainThread {
        finishTask()
      } else {
        DispatchQueue.main.async(execute: finishTask)
      }
    }

    let drained = DispatchSemaphore(value: 0)
    let handles = attached.compactMap { OpaquePointer(bitPattern: $0) }
    queue.async {
      for handle in handles {
        self.set(handle, "vid", "no")
        let cleared = self.poll(timeout: Self.detachTimeout) {
          (self.api.getString(handle, "current-vo") ?? "").isEmpty
        }
        if !cleared {
          self.log(
            "background detach timed out after \(Self.detachTimeout)s waiting for current-vo to clear"
          )
        }
      }
      drained.signal()
      DispatchQueue.main.async(execute: finishTask)
    }

    if drained.wait(timeout: .now() + Self.detachTimeout) == .success {
      finishTask()
    }
  }

  /// Restores video output for handles suspended on backgrounding that are
  /// still attached to a live host view in a window. Runs on the main thread.
  func handleWillEnterForeground() {
    suspension.setInBackground(false)
    resetAttachedCommittedEdr()

    let suspended = suspension.takeAll()
    guard !suspended.isEmpty else { return }

    let liveHandles: [OpaquePointer] = suspended.compactMap { handleValue in
      let hasLiveView = attachedViews.contains {
        $0.attachedHandle == handleValue && $0.window != nil
      }
      guard hasLiveView else { return nil }
      return OpaquePointer(bitPattern: handleValue)
    }
    guard !liveHandles.isEmpty else { return }

    queue.async {
      for handle in liveHandles {
        self.set(handle, "vid", "auto")
      }
    }
  }

  private func resetAttachedCommittedEdr() {
    for view in attachedViews { view.resetCommittedEdr() }
  }

  /// Each attached handle once, in view order.
  private func attachedHandles() -> [Int] {
    var handles: [Int] = []
    var seen: Set<Int> = []
    for view in attachedViews {
      if let handleValue = view.attachedHandle, seen.insert(handleValue).inserted {
        handles.append(handleValue)
      }
    }
    return handles
  }
}
